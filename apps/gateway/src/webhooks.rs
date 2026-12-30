//! Each worker has one explicitly approved tenant, sink and event allowlist.
//! Stable event IDs support receiver-side deduplication after ambiguous sends.
use crate::trusted::Destination;
use axum::{
    body::Body,
    http::{HeaderValue, Request},
};
use gateway_control::store::Tenant;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    org: Uuid,
    project: Uuid,
    sink: Uuid,
    url: String,
    ca_file: PathBuf,
    key_file: PathBuf,
    since_unix: i64,
    kinds: Vec<String>,
}
pub struct Worker {
    tenant: Tenant,
    pool: PgPool,
    destination: Destination,
    token: HeaderValue,
    sink: Uuid,
    since: i64,
    kinds: Vec<String>,
}
impl Worker {
    pub fn load(pool: PgPool, raw: &[u8]) -> Result<Self> {
        let c: Config = serde_json::from_slice(raw).map_err(|_| "invalid webhook settings")?;
        if c.sink.is_nil()
            || c.since_unix < 0
            || c.kinds.is_empty()
            || !c.kinds.iter().all(|k| {
                matches!(
                    k.as_str(),
                    "budget.threshold"
                        | "usage.conflict"
                        | "usage.overrun"
                        | "reconciliation.assigned"
                )
            })
        {
            return Err("invalid webhook scope".into());
        }
        let destination = Destination::new(&c.url, &c.ca_file)?;
        let credential = std::fs::read_to_string(c.key_file)?;
        let credential = credential.trim_end_matches(['\r', '\n']);
        if !(16..=4096).contains(&credential.len())
            || !credential.bytes().all(|c| c.is_ascii_graphic())
        {
            return Err("invalid webhook credential".into());
        }
        let mut token = HeaderValue::from_str(&format!("Bearer {credential}"))?;
        token.set_sensitive(true);
        Ok(Self {
            pool,
            destination,
            token,
            tenant: Tenant {
                org: c.org,
                project: c.project,
            },
            sink: c.sink,
            since: c.since_unix,
            kinds: c.kinds,
        })
    }

    /// Claim in a short transaction, commit before networking and fence stale workers.
    pub async fn step(&self) -> Result<bool> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        sqlx::query("INSERT INTO celestia.webhook_deliveries(org_id,project_id,sink,event_id)
            SELECT o.org_id,o.project_id,$1,o.event_id FROM celestia.outbox o
            WHERE o.kind=ANY($2) AND o.created_at>=to_timestamp($3::bigint)
              AND NOT EXISTS(SELECT FROM celestia.webhook_deliveries d WHERE d.sink=$1 AND d.event_id=o.event_id)
            ORDER BY o.created_at,o.event_id LIMIT 100 ON CONFLICT DO NOTHING")
            .bind(self.sink).bind(&self.kinds).bind(self.since).execute(&mut *tx).await?;
        let row=sqlx::query("WITH candidate AS (
              SELECT d.id,o.kind,o.payload::text AS body FROM celestia.webhook_deliveries d
              JOIN celestia.outbox o USING(org_id,project_id,event_id)
              WHERE d.sink=$1 AND d.next_at<=now() AND d.state IN ('queued','sending')
                AND o.kind=ANY($2) AND o.created_at>=to_timestamp($3::bigint)
              ORDER BY d.next_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED)
            UPDATE celestia.webhook_deliveries d SET state='sending',version=version+1,attempts=attempts+1,
              next_at=now()+interval '30 seconds' FROM candidate c WHERE d.id=c.id
            RETURNING d.id,d.event_id,d.version,d.attempts,c.kind,c.body")
            .bind(self.sink).bind(&self.kinds).bind(self.since).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        let Some(row) = row else { return Ok(false) };
        let id: Uuid = row.try_get("event_id")?;
        let kind: &str = row.try_get("kind")?;
        let source: Value = serde_json::from_str(row.try_get("body")?)?;
        let mut envelope = json!({"event_id":id,"kind":kind,"project_id":self.tenant.project});
        let field = if kind == "budget.threshold" {
            "window_id"
        } else {
            "reservation_id"
        };
        if let Some(resource) = source[field].as_str().and_then(|s| s.parse::<Uuid>().ok()) {
            envelope[field] = json!(resource)
        }
        if kind == "budget.threshold"
            && let Some(t) = source["threshold"]
                .as_u64()
                .filter(|n| (1..=100).contains(n))
        {
            envelope["threshold"] = json!(t);
        }
        let request = Request::post("/")
            .header("content-type", "application/json")
            .header("idempotency-key", id.to_string())
            .header("authorization", self.token.clone())
            .body(Body::from(envelope.to_string()))?;
        let (ok, code) = match self.destination.exchange(request, 0).await {
            Ok((status, _)) => (status.is_success(), format!("http_{}", status.as_u16())),
            Err(code) => (false, code.to_owned()),
        };
        let attempts: i32 = row.try_get("attempts")?;
        let state = if ok {
            "delivered"
        } else if attempts >= 5 {
            "failed"
        } else {
            "queued"
        };
        let delay = 1_i32 << attempts.min(8);
        let mut tx = self.tenant.begin(&self.pool).await?;
        sqlx::query(
            "UPDATE celestia.webhook_deliveries SET state=$1,last_result=$2,
            next_at=now()+make_interval(secs=>$3::integer),version=version+1
            WHERE id=$4 AND version=$5 AND state='sending'",
        )
        .bind(state)
        .bind(code)
        .bind(delay)
        .bind(row.try_get::<Uuid, _>("id")?)
        .bind(row.try_get::<i64, _>("version")?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }
}

#[tokio::main]
pub async fn start() -> Result<()> {
    let settings = std::fs::read(std::env::var("CELESTIA_WEBHOOK_CONFIG")?)?;
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let worker = Worker::load(pool, &settings)?;
    let stop = gateway_runtime::shutdown::listen()?;
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _=&mut stop=>return Ok(()),
            result=worker.step()=>if !result?{tokio::select!{
                _=&mut stop=>return Ok(()),
                _=tokio::time::sleep(Duration::from_secs(2))=>()
            }}
        }
    }
}
