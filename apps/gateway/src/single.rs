//! Compose-only synthetic profile. Two isolated listeners and database pools.
use crate::{
    bootstrap::ModelService,
    synthetic::{self, Mock},
};
use axum::{Router, extract::Path, http::StatusCode, routing::get};
use gateway_control::{
    admin::{self, Management},
    config::publish::Registry,
    identity::{keys::KeyService, roles::IdentityProvider},
    store::Tenant,
};
use gateway_llm::router::Capabilities;
use gateway_runtime::{
    ports::{
        Clock,
        registry::{Draft, Node},
    },
    snapshot::{Installed, Inventory},
};
use jsonwebtoken::{Algorithm, DecodingKey, get_current_timestamp as now};
use sqlx::postgres::PgPoolOptions;
use std::{future::IntoFuture, sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::sleep};
use tower::limit::ConcurrencyLimitLayer;

pub(crate) struct WallClock;
impl Clock for WallClock {
    fn now_ms(&self) -> u64 {
        now() * 1000
    }
}
pub(crate) type Models = ModelService<WallClock>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) fn drills() -> bool {
    std::env::var("CELESTIA_DRILLS").as_deref() == Ok("1")
}
const NODE: &str = "single";

async fn synchronize(registry: &Registry, models: &Models, etag: &mut String) -> Result<()> {
    if let Some(mut env) = registry
        .poll(NODE, etag, Duration::ZERO)
        .await
        .map_err(|_| "poll")?
    {
        // Only the isolated demo owns its fixture and renews it while idle.
        if env.revision.expires_at <= now() + 120 {
            env = registry
                .publish(
                    registry.tenant.org,
                    env.revision.payload,
                    env.revision.revision,
                    now(),
                )
                .await
                .map_err(|_| "renew")?;
        }
        let ack = models
            .installed
            .apply("control", env, &registry.inventory, now());
        registry.acknowledge(NODE, &ack).await.map_err(|_| "ack")?;
        if !ack.accepted {
            return Err("rejected".into());
        }
        *etag = ack.digest;
    }
    Ok(())
}

pub(crate) async fn asset(Path(file): Path<String>) -> ResultAsset {
    let kind = if file.ends_with(".js") {
        "text/javascript"
    } else if file.ends_with(".css") {
        "text/css"
    } else {
        return Err(StatusCode::NOT_FOUND);
    };
    if !file
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let bytes = tokio::fs::read(format!("dashboard/assets/{file}"))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(([("content-type", kind)], bytes))
}
type ResultAsset = std::result::Result<([(&'static str, &'static str); 1], Vec<u8>), StatusCode>;

#[tokio::main]
pub async fn start() -> Result<()> {
    let uri = std::env::var("DATABASE_URL")?;
    let secret = std::env::var("SYNTHETIC_SIGNER")?;
    if secret.len() < 48 {
        return Err("short signer".into());
    }
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&uri)
        .await?;
    let data_pool = PgPoolOptions::new()
        .max_connections(32)
        .connect(&uri)
        .await?;
    let mut draft: Draft =
        serde_json::from_str(include_str!("../../../spec/fixtures/registry/draft.json"))?;
    let tenant = Tenant {
        org: draft.scope.org_id.parse()?,
        project: draft.scope.project_id.parse()?,
    };
    draft.policies[0].principal = tenant.org.to_string();
    draft.policies[0].allow.push("agent:review".into());
    draft.nodes = [NODE.into()].into();
    let node = Node {
        id: NODE.into(),
        scope: draft.scope.clone(),
        adapters: ["openai_compatible".into()].into(),
        bindings: ["2026-07-28".into(), "1.0".into()].into(),
    };
    let mut inventory = Inventory {
        nodes: [(NODE.into(), node.clone())].into(),
        secrets: ["vault://test/mock".into()].into(),
        backends: ["github".into(), "review_backend".into()].into(),
        rates: [("local".into(), "mock-text".into(), "text-v1".into())].into(),
    };
    if drills() {
        inventory
            .rates
            .insert(("capacity".into(), "mock-text".into(), "cap-v1".into()));
    }
    let registry = Registry {
        pool,
        tenant,
        inventory,
    };
    if registry
        .poll(NODE, "", Duration::ZERO)
        .await
        .map_err(|_| "fetch")?
        .is_none()
    {
        registry
            .publish(tenant.org, draft, 0, now())
            .await
            .map_err(|_| "bootstrap")?;
    }
    let control = Arc::new(Management {
        registry,
        idp: IdentityProvider::new(
            "urn:celestia:synthetic",
            "dashboard",
            DecodingKey::from_secret(secret.as_bytes())?,
            Algorithm::HS256,
        ),
    });
    let mut catalog: gateway_llm::router::Catalog = [(
        ("local".into(), "mock-text".into()),
        Capabilities {
            streaming: true,
            text: true,
            cancellation: true,
            max_input_bytes: 65536,
            max_output_tokens: 200,
            timeout_ms: 5000,
        },
    )]
    .into();
    if drills() {
        let caps = catalog[&("local".into(), "mock-text".into())].clone();
        catalog.insert(("capacity".into(), "mock-text".into()), caps);
    }
    let models = Arc::new(ModelService::new(
        KeyService {
            pool: data_pool,
            clock: WallClock,
        },
        Installed::new(node, "control".into()),
        catalog,
        120000,
    ));
    let mut tag = String::new();
    synchronize(&control.registry, &models, &mut tag).await?;
    let (source, cache) = (control.clone(), models.clone());
    tokio::spawn(async move {
        loop {
            sleep(Duration::from_secs(1)).await;
            if cache.installed.read(now() + 120).is_none() {
                tag.clear()
            }
            if synchronize(&source.registry, &cache, &mut tag)
                .await
                .is_err()
            {
                eprintln!("snapshot synchronization failed")
            }
        }
    });
    let mock = Arc::new(Mock::default());
    let service = synthetic::routes(models.clone(), mock.clone()).merge(models.clone().routes());
    let monitor = models.clone();
    let probes = Router::new()
        .route("/livez", get(|| async { StatusCode::OK }))
        .route(
            "/readyz",
            get(move || {
                let svc = monitor.clone();
                async move {
                    if svc.installed.read(now()).is_some()
                        && sqlx::query("SELECT 1")
                            .execute(&svc.keys.pool)
                            .await
                            .is_ok()
                    {
                        StatusCode::OK
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                }
            }),
        );
    let metrics = Arc::new(crate::monitor::Metrics::default());
    let admin_pool = control.registry.pool.clone();
    let data = service
        .layer(axum::middleware::from_fn_with_state(
            metrics.clone(),
            crate::monitor::observe,
        ))
        .layer(ConcurrencyLimitLayer::new(256))
        .merge(probes.clone());
    let index = tokio::fs::read_to_string("dashboard/index.html").await?;
    let management=admin::routes(control).merge(probes)
 .route("/",get(move||async move{([("content-type","text/html; charset=utf-8"),("content-security-policy","default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'")],index)}))
 .route("/assets/{file}",get(asset))
 .merge(models.clone().routes())
 .route("/metrics",get(move||async move{metrics.scrape(&admin_pool,tenant,&models,&mock).await}))
 .layer(ConcurrencyLimitLayer::new(32));
    let management = if std::env::var("CELESTIA_BENCHMARK").as_deref() == Ok("1") {
        management.nest("/_mock", crate::baseline::routes())
    } else {
        management
    };
    let ingress = TcpListener::bind("0.0.0.0:8080").await?;
    let admin = TcpListener::bind(
        std::env::var("CELESTIA_ADMIN_BIND").unwrap_or_else(|_| "127.0.0.1:8081".into()),
    )
    .await?;
    let a = gateway_runtime::shutdown::listen()?;
    let b = gateway_runtime::shutdown::listen()?;
    println!("Synthetic data and management listeners ready");
    tokio::try_join!(
        axum::serve(ingress, data)
            .with_graceful_shutdown(a)
            .into_future(),
        axum::serve(admin, management)
            .with_graceful_shutdown(b)
            .into_future()
    )?;
    Ok(())
}
