//! Replica-safe control APIs. Scope and service role originate from the listener.
mod calls;
mod delegations;
mod jobs;

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode as Code},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use gateway_control::{
    admin::{self, Management},
    config::publish::Registry,
    identity::{
        keys::{Failure, KeyService},
        roles::IdentityProvider,
    },
    store::Tenant,
};
use gateway_runtime::{
    cluster::{fixture, now},
    mesh::{self, PROJECT, Peer},
    ports::{Clock, ExecutionContext, registry::Acknowledgement},
};
use jsonwebtoken::{Algorithm, DecodingKey};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::{collections::HashMap, future::IntoFuture, sync::Arc, time::Duration};
use tokio::net::TcpListener;
use uuid::Uuid;

pub(super) struct App {
    admin: Arc<Management>,
    node: String,
}
type Shared = Arc<App>;
type Tx = Transaction<'static, Postgres>;
const FAIL: Code = Code::SERVICE_UNAVAILABLE;
const DENY: Code = Code::FORBIDDEN;
const BAD: Code = Code::UNPROCESSABLE_ENTITY;
struct Wall;
impl Clock for Wall {
    fn now_ms(&self) -> u64 {
        now() * 1000
    }
}
fn string<'a>(input: &'a Value, key: &str) -> Result<&'a str, Code> {
    input[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() < 4096)
        .ok_or(BAD)
}
fn uuid(input: &Value, key: &str) -> Result<Uuid, Code> {
    string(input, key)?.parse().map_err(|_| BAD)
}
impl App {
    fn registry(&self) -> &Registry {
        &self.admin.registry
    }
    fn scope(&self) -> Tenant {
        self.registry().tenant
    }
    fn pool(&self) -> &PgPool {
        &self.registry().pool
    }
    async fn begin(&self) -> Result<Tx, Code> {
        self.scope().begin(self.pool()).await.map_err(|_| FAIL)
    }
    async fn authorize(&self, peer: &Peer, body: &Value) -> Result<Value, Code> {
        let kind = string(body, "action")?;
        if !peer.permits(kind) || !matches!(kind, "model" | "tool" | "agent") {
            return Err(DENY);
        }
        let resource = string(body, "resource")?;
        let credentials = string(body, "credentials")?;
        let grant = format!("{kind}:{resource}");
        let mut ctx = if credentials.starts_with("dg_") {
            self.redeem(peer, credentials, &grant).await?
        } else {
            KeyService {
                pool: self.pool().clone(),
                clock: Wall,
            }
            .authorize(credentials, kind, resource)
            .await
            .map_err(|e| match e {
                Failure::Forbidden => DENY,
                Failure::Unauthorized => Code::UNAUTHORIZED,
                _ => FAIL,
            })?
        };
        let active = self
            .registry()
            .poll(peer.name(), "", Duration::ZERO)
            .await
            .map_err(|_| FAIL)?
            .ok_or(FAIL)?;
        let revision = active.revision;
        if ctx.scope != revision.payload.scope {
            return Err(Code::NOT_FOUND);
        }
        if revision.expires_at <= now() {
            return Err(FAIL);
        }
        if body["revision"].as_u64() != Some(revision.revision) {
            return Err(Code::PRECONDITION_FAILED);
        }
        if ctx.delegation_depth > 0 && ctx.policy_revision != revision.revision {
            return Err(DENY);
        }
        if !revision.payload.policies.iter().any(|p| {
            p.principal == ctx.principal_id && p.allow.contains(&grant) && !p.deny.contains(&grant)
        }) {
            return Err(DENY);
        }
        if !body["input_rule"].is_null() {
            let rule = serde_json::from_value(body["input_rule"].clone()).map_err(|_| BAD)?;
            gateway_control::identity::blocked(self.pool(), &ctx, rule)
                .await
                .map_err(|_| FAIL)?;
            return Err(DENY);
        }
        ctx.policy_revision = revision.revision;
        let mut tx = self.begin().await?;
        let tenant = self.scope();
        let key = ctx.key_id.parse::<Uuid>().map_err(|_| FAIL)?;
        let tokens = if kind == "model" { 1200_i64 } else { 0 };
        let updated=sqlx::query("INSERT INTO celestia.rate_windows AS w(org_id,project_id,key_id,action,window_start,calls,tokens)
 VALUES ($1,$2,$3,$4,date_trunc('minute',now()),1,$5)
 ON CONFLICT (org_id,project_id,key_id,action,window_start) DO UPDATE SET calls=w.calls+1,tokens=w.tokens+excluded.tokens
 WHERE w.calls<120 AND w.tokens+excluded.tokens<=144000")
 .bind(tenant.org).bind(tenant.project).bind(key).bind(kind).bind(tokens).execute(&mut *tx).await.map_err(|_|FAIL)?;
        if updated.rows_affected() == 0 {
            return Err(Code::TOO_MANY_REQUESTS);
        }
        let data = json!(ctx);
        sqlx::query("INSERT INTO celestia.service_receipts(org_id,project_id,request_id,node_id,key_id,resource,context)
 VALUES ($1,$2,$3,$4,$5,$6,$7::text::jsonb)")
 .bind(tenant.org).bind(tenant.project).bind(uuid(&data,"request_id")?).bind(peer.name()).bind(key).bind(resource).bind(data.to_string())
 .execute(&mut *tx).await.map_err(|_|FAIL)?;
        tx.commit().await.map_err(|_| FAIL)?;
        Ok(data)
    }
    async fn receipt(&self, peer: &Peer, body: &Value) -> Result<(ExecutionContext, String), Code> {
        let mut tx = self.begin().await?;
        let (raw,resource):(String,String)=sqlx::query_as("SELECT r.context::text,r.resource FROM celestia.service_receipts r JOIN celestia.api_keys k USING(org_id,project_id,key_id)
 WHERE r.request_id=$1 AND r.node_id=$2 AND r.expires_at>now() AND k.revoked_at IS NULL AND k.expires_at>now()")
 .bind(uuid(body,"request_id")?).bind(peer.name()).fetch_optional(&mut *tx).await.map_err(|_|FAIL)?.ok_or(DENY)?;
        tx.commit().await.map_err(|_| FAIL)?;
        Ok((serde_json::from_str(&raw).map_err(|_| FAIL)?, resource))
    }
}
async fn handle(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    Path(path): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    method: Method,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, Code> {
    let segments: Vec<_> = path.split('/').collect();
    if let ["snapshots", scope] = segments.as_slice() {
        if method != Method::GET
            || *scope != PROJECT
            || params.get("node_id").map(String::as_str) != Some(peer.name())
        {
            return Err(DENY);
        }
        if params.get("supported_versions").map(String::as_str) != Some("1") {
            return Err(Code::PRECONDITION_FAILED);
        }
        let tag = headers
            .get("if-none-match")
            .and_then(|s| s.to_str().ok())
            .unwrap_or("")
            .trim_matches('"');
        let Some(env) = app
            .registry()
            .poll(
                peer.name(),
                tag,
                if tag.is_empty() {
                    Duration::ZERO
                } else {
                    Duration::from_secs(2)
                },
            )
            .await
            .map_err(|_| FAIL)?
        else {
            return Ok(Code::NOT_MODIFIED.into_response());
        };
        let v = &env.revision;
        if v.expires_at <= now() {
            return Err(FAIL);
        }
        let value = json!({"schema_version":1,"org_id":PROJECT,"project_id":PROJECT,"revision":v.revision,"digest":env.digest,"expires_at":v.expires_at,"pricing_revision":1,"policies":v.payload.policies,"envelope":env});
        return Ok(([("etag", format!("\"{}\"", env.digest))], Json(value)).into_response());
    }
    let body: Value = if method == Method::GET {
        json!({"request_id":params.get("request_id")})
    } else {
        serde_json::from_slice(&bytes).map_err(|_| BAD)?
    };
    let result = match (method.clone(), segments.as_slice()) {
        (Method::POST, ["acks"]) => {
            if body["node_id"] != peer.name() {
                return Err(DENY);
            }
            let ack = Acknowledgement {
                node_id: peer.name().into(),
                revision: body["revision"].as_u64().ok_or(BAD)?,
                digest: string(&body, "digest")?.into(),
                accepted: body["status"] == "accepted",
                reason: if body["status"] == "accepted" {
                    None
                } else {
                    Some("registration rejected".into())
                },
            };
            app.registry()
                .acknowledge(peer.name(), &ack)
                .await
                .map_err(|_| FAIL)?;
            let mut tx = app.begin().await?;
            sqlx::query("INSERT INTO celestia.node_heartbeats(org_id,project_id,node_id,last_seen) VALUES ($1,$2,$3,now()) ON CONFLICT (org_id,project_id,node_id) DO UPDATE SET last_seen=now()")
 .bind(app.scope().org).bind(app.scope().project).bind(peer.name()).execute(&mut *tx).await.map_err(|_|FAIL)?;
            tx.commit().await.map_err(|_| FAIL)?;
            json!({"status":"accepted"})
        }
        (Method::POST, ["authorize"]) => app.authorize(&peer, &body).await?,
        _ => app.call(&peer, &method, &segments, &body).await?,
    };
    Ok(([("cache-control", "no-store")], Json(result)).into_response())
}
#[tokio::main]
pub async fn run() -> mesh::Result<()> {
    let node = std::env::var("CELESTIA_NODE")?;
    if !matches!(node.as_str(), "control-1" | "control-2") {
        return Err("wrong node".into());
    }
    let secret = std::env::var("SYNTHETIC_SIGNER")?;
    if secret.len() < 48 {
        return Err("invalid signing secret".into());
    }
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(24)
        .connect(&std::env::var("DATABASE_URL")?)
        .await?;
    let tenant = Tenant {
        org: PROJECT.parse()?,
        project: PROJECT.parse()?,
    };
    let (inventory, draft) = fixture();
    let registry = Registry {
        pool,
        tenant,
        inventory,
    };
    if registry
        .poll("llm-1", "", Duration::ZERO)
        .await
        .map_err(|_| "poll failed")?
        .is_none()
    {
        match registry.publish(tenant.org, draft, 0, now()).await {
            Ok(_) | Err(gateway_control::config::publish::Error::Conflict) => (),
            _ => return Err("publication failed".into()),
        }
    }
    let admin = Arc::new(Management {
        registry,
        idp: IdentityProvider::new(
            "urn:celestia:synthetic",
            "dashboard",
            DecodingKey::from_secret(secret.as_bytes())?,
            Algorithm::HS256,
        ),
    });
    let app = Arc::new(App {
        admin: admin.clone(),
        node,
    });
    let jobs = app.clone();
    tokio::spawn(async move { jobs.worker().await });
    let probe = app.clone();
    let external = admin::routes(admin)
        .route("/livez", get(|| async { Code::OK }))
        .route(
            "/readyz",
            get(move || async move {
                if sqlx::query("SELECT 1").execute(probe.pool()).await.is_ok() {
                    Code::OK
                } else {
                    FAIL
                }
            }),
        );
    let internal = Router::new()
        .route("/internal/v1/{*path}", any(handle))
        .with_state(app);
    let server = axum::serve(TcpListener::bind("0.0.0.0:8081").await?, external)
        .with_graceful_shutdown(gateway_runtime::shutdown::listen()?);
    tokio::try_join!(mesh::listen(internal), async {
        server
            .into_future()
            .await
            .map_err(|e| -> mesh::Error { Box::new(e) })
    })?;
    Ok(())
}
