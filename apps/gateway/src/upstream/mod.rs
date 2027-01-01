//! Explicit operator-configured upstream mode. Synthetic profiles never load these bindings.
pub(crate) mod background;
mod health;
pub(crate) mod history;
pub(crate) mod hosted;
pub(crate) mod managed;
mod pool;
mod relay;
pub(crate) mod remote;
pub(crate) mod telemetry;
mod transport;
use crate::{bootstrap::ModelService, single::WallClock};
use axum::{
    Json, Router,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use gateway_control::{config::publish::Registry, identity::keys::KeyService, store::Tenant};
use gateway_llm::router::Capabilities;
use gateway_runtime::{
    ports::{
        Clock,
        registry::{Draft, Node, Target},
    },
    snapshot::{Installed, Inventory},
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use transport::Endpoint;
use uuid::Uuid;

pub(crate) use relay::Call;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    #[serde(default = "native")]
    adapter: String,
    provider: String,
    model: String,
    rate_id: String,
    secret_ref: String,
    origin: String,
    ca_file: PathBuf,
    key_file: PathBuf,
    #[serde(default)]
    managed: bool,
    input_ceiling: u32,
    output_ceiling: u32,
    timeout_secs: u64,
    #[serde(default = "idle_limit")]
    max_idle_connections: u8,
    storage_deployment: Option<Uuid>,
    required_alias: Option<String>,
    #[serde(default)]
    hosted: hosted::Capabilities,
    #[serde(default)]
    reviewed_reads: Vec<remote::Read>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    org: Uuid,
    project: Uuid,
    node: String,
    rpm: u32,
    otlp_http: Option<std::net::SocketAddr>,
    #[serde(default)]
    lowest_hold: BTreeMap<String, String>,
    bindings: Vec<Binding>,
}

#[derive(Debug)]
pub(crate) enum Error {
    Invalid,
    Offline,
    BadReply,
    Limited,
    TimedOut,
    Store,
    Consumed,
    InputBlocked,
}
fn idle_limit() -> u8 {
    4
}
fn native() -> String {
    "openai_compatible".into()
}
type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::InputBlocked => (StatusCode::FORBIDDEN, "input_blocked"),
            Self::Consumed => (StatusCode::CONFLICT, "approval_consumed"),
            Self::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_capability"),
            Self::Offline => (StatusCode::SERVICE_UNAVAILABLE, "no_safe_route"),
            Self::Limited => (StatusCode::TOO_MANY_REQUESTS, "upstream_rate_limit"),
            Self::BadReply => (StatusCode::BAD_GATEWAY, "invalid_upstream_reply"),
            Self::TimedOut => (StatusCode::GATEWAY_TIMEOUT, "upstream_timeout"),
            Self::Store => (StatusCode::SERVICE_UNAVAILABLE, "settlement_unavailable"),
        };
        (
            status,
            Json(json!({"error":{"type":"gateway_error","code":code,"message":code}})),
        )
            .into_response()
    }
}
#[derive(Default)]
pub(crate) struct Bindings {
    endpoints: BTreeMap<(String, String), Arc<Endpoint>>,
    pub lowest_hold: BTreeMap<String, String>,
}
impl Bindings {
    pub fn resolve(&self, draft: &Draft, t: &Target) -> Option<Arc<Endpoint>> {
        let e = self.endpoints.get(&(t.provider.clone(), t.model.clone()))?;
        let p = draft.providers.get(&t.provider)?;
        (e.config.secret_ref == p.secret_ref
            && p.adapter == e.config.adapter
            && e.config.rate_id == t.rate_id)
            .then(|| e.clone())
    }
}

async fn refresh<C: Clock + Send + Sync + 'static>(
    service: &ModelService<C>,
    registry: &Registry,
    etag: &mut String,
) -> Result<()> {
    let node = &service.installed.node.id;
    let env = registry
        .poll(node, etag, Duration::ZERO)
        .await
        .map_err(|_| Error::Store)?;
    if let Some(env) = env {
        let draft = &env.revision.payload;
        if !draft.routes.values().flatten().all(|target| {
            service
                .upstreams
                .as_ref()
                .and_then(|b| b.resolve(draft, target))
                .is_some()
        }) {
            return Err(Error::Invalid);
        }
        let ack = service.installed.apply(
            "control",
            env,
            &registry.inventory,
            service.keys.clock.now_ms() / 1000,
        );
        registry
            .acknowledge(node, &ack)
            .await
            .map_err(|_| Error::Store)?;
        if !ack.accepted {
            return Err(Error::Invalid);
        }
        *etag = ack.digest;
    }
    if etag.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Bind an existing project and authorized control-plane revision to trusted local files.
pub async fn router<C: Clock + Send + Sync + 'static>(
    pool: sqlx::PgPool,
    clock: C,
    settings: &[u8],
) -> std::result::Result<Router, &'static str> {
    let cfg: Settings = serde_json::from_slice(settings).map_err(|_| "invalid configuration")?;
    if cfg.rpm == 0 || cfg.bindings.is_empty() || cfg.node.is_empty() {
        return Err("missing bindings");
    }
    let tenant = Tenant {
        org: cfg.org,
        project: cfg.project,
    };
    managed::validate(&cfg)?;
    let mut tools = remote::registered(&cfg.bindings)?;
    if cfg.bindings.iter().any(|b| b.hosted.enabled()) {
        if cfg.bindings.iter().any(|b| {
            b.hosted.enabled() && (!b.hosted.owned(cfg.project) || b.adapter != "openai_compatible")
        }) {
            return Err("invalid hosted owner");
        }
        tools.push(gateway_runtime::ports::registry::Binding {
            name: "hosted".into(),
            backend: "hosted".into(),
            version: "hosted-v1".into(),
        });
    }
    let node = Node {
        id: cfg.node.clone(),
        scope: gateway_runtime::ports::Scope {
            org_id: cfg.org.to_string(),
            project_id: cfg.project.to_string(),
        },
        adapters: cfg.bindings.iter().map(|b| b.adapter.clone()).collect(),
        bindings: tools.iter().map(|t| t.version.clone()).collect(),
    };
    let mut inventory = Inventory {
        nodes: [(cfg.node, node.clone())].into(),
        backends: tools.into_iter().map(|t| t.backend).collect(),
        ..Default::default()
    };
    let mut catalog = BTreeMap::new();
    if cfg
        .lowest_hold
        .values()
        .any(|c| c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()))
    {
        return Err("invalid routing currency");
    }
    let mut bindings = Bindings {
        lowest_hold: cfg.lowest_hold,
        ..Default::default()
    };
    for b in cfg.bindings {
        let key = (b.provider.clone(), b.model.clone());
        inventory.secrets.insert(b.secret_ref.clone());
        inventory
            .rates
            .insert((b.provider.clone(), b.model.clone(), b.rate_id.clone()));
        let endpoint = Endpoint::load(b).map_err(|_| "invalid upstream binding")?;
        catalog.insert(
            key.clone(),
            Capabilities {
                streaming: true,
                text: true,
                cancellation: true,
                max_input_bytes: 65536,
                max_output_tokens: endpoint.config.output_ceiling,
                timeout_ms: endpoint.config.timeout_secs * 1000,
            },
        );
        if bindings.endpoints.insert(key, Arc::new(endpoint)).is_some() {
            return Err("duplicate binding");
        }
    }
    let registry = Registry {
        pool: pool.clone(),
        tenant,
        inventory,
    };
    let mut service = ModelService::new(
        KeyService { pool, clock },
        Installed::new(node, "control".into()),
        catalog,
        cfg.rpm,
    );
    service.upstreams = Some(bindings);
    service.exporter = telemetry::Exporter::new(cfg.otlp_http)?;
    let mut tag = String::new();
    refresh(&service, &registry, &mut tag)
        .await
        .map_err(|_| "no matching revision")?;
    let service = Arc::new(service);
    let weak = Arc::downgrade(&service);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let Some(svc) = weak.upgrade() else { break };
            if refresh(&svc, &registry, &mut tag).await.is_err() {
                eprintln!("upstream revision unavailable")
            }
        }
    });
    Ok(service
        .routes()
        .layer(tower::limit::ConcurrencyLimitLayer::new(128)))
}

#[tokio::main]
pub async fn start() -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let settings = std::fs::read(std::env::var("CELESTIA_UPSTREAM_CONFIG")?)?;
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let app = router(pool, WallClock, &settings).await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 8080)).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(gateway_runtime::shutdown::listen()?)
        .await?;
    Ok(())
}
