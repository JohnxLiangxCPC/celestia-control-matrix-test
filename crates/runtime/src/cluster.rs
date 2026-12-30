//! Local cluster registration, snapshot installation and bounded process lifecycle.
use crate::{
    mesh::{Client, NODES, PROJECT, Result},
    ports::{
        ExecutionContext,
        registry::{Draft, Envelope, Node},
    },
    snapshot::{Installed, Inventory},
};
use axum::{
    Router,
    http::{HeaderMap, Method, StatusCode as Code},
    routing::get,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, time::sleep};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn enabled() -> bool {
    std::env::var("CELESTIA_CLUSTER").as_deref() == Ok("1")
        && std::env::args().skip(1).eq(["serve"])
}
pub fn fixture() -> (Inventory, Draft) {
    let mut draft: Draft =
        serde_json::from_str(include_str!("../../../spec/fixtures/registry/draft.json"))
            .expect("valid fixture");
    draft.policies[0].principal = PROJECT.into();
    draft.policies[0].allow.push("agent:review".into());
    draft.nodes = NODES.into_iter().map(String::from).collect();
    let inventory = Inventory {
        nodes: NODES
            .into_iter()
            .map(|id| {
                (
                    id.into(),
                    Node {
                        id: id.into(),
                        scope: draft.scope.clone(),
                        adapters: ["openai_compatible".into()].into(),
                        bindings: ["2026-07-28".into(), "1.0".into()].into(),
                    },
                )
            })
            .collect(),
        secrets: ["vault://test/mock".into()].into(),
        rates: [("local".into(), "mock-text".into(), "text-v1".into())].into(),
        backends: ["github".into(), "review_backend".into()].into(),
    };
    (inventory, draft)
}
pub struct Replica {
    pub client: Client,
    installed: Installed,
    inventory: Inventory,
    ready: AtomicBool,
}
pub type Shared = Arc<Replica>;
impl Replica {
    async fn refresh(&self) -> Result<()> {
        let id = &self.client.node;
        let route = format!("/internal/v1/snapshots/{PROJECT}?node_id={id}&supported_versions=1");
        let previous = self.installed.read(now());
        let tag = previous
            .as_ref()
            .filter(|_| cfg!(feature = "conditional-poll"))
            .map(|v| v.digest.as_str());
        let reply = self
            .client
            .rpc_with_tag(Method::GET, &route, Value::Null, tag)
            .await
            .map_err(|_| "snapshot unavailable")?;
        let env: Envelope = if reply.is_null() {
            let env = previous
                .filter(|env| env.revision.expires_at > now())
                .ok_or("no usable snapshot")?;
            (*env).clone()
        } else {
            serde_json::from_value(reply["envelope"].clone())?
        };
        let ack = self.installed.apply("control", env, &self.inventory, now());
        self.client.rpc(Method::POST,"/internal/v1/acks",json!({"node_id":id,"revision":ack.revision,"digest":ack.digest,"status":if ack.accepted{"accepted"}else{"rejected"},"reason":ack.reason.unwrap_or_default()})).await.map_err(|_|"ack failed")?;
        if !ack.accepted {
            return Err("snapshot rejected".into());
        }
        Ok(())
    }
    fn healthy(&self) -> bool {
        self.ready.load(Ordering::Acquire) && self.installed.read(now()).is_some()
    }
    pub async fn authorize(
        &self,
        headers: &HeaderMap,
        action: &str,
        resource: &str,
    ) -> std::result::Result<ExecutionContext, Code> {
        self.authorize_input(headers, action, resource, &Value::Null)
            .await
    }
    pub async fn authorize_input(
        &self,
        headers: &HeaderMap,
        action: &str,
        resource: &str,
        input: &Value,
    ) -> std::result::Result<ExecutionContext, Code> {
        if !self.healthy() {
            return Err(Code::SERVICE_UNAVAILABLE);
        }
        let mut snapshot = self
            .installed
            .read(now())
            .ok_or(Code::SERVICE_UNAVAILABLE)?;
        let credentials = headers
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .ok_or(Code::UNAUTHORIZED)?;
        let input_rule = crate::input::inspect(&snapshot.revision.payload.scope, input)
            .map_err(|_| Code::SERVICE_UNAVAILABLE)?;
        let authorize = |revision: u64| {
            self.client.rpc(Method::POST,"/internal/v1/authorize",
            json!({"credentials":credentials,"resource":resource,"action":action,"revision":revision,"input_rule":input_rule}))
        };
        let response = match authorize(snapshot.revision.revision).await {
            // Only a definitive pre-dispatch policy mismatch is retryable.
            // Delegations are single use and must never be replayed.
            Err(Code::PRECONDITION_FAILED) if !credentials.starts_with("dg_") => {
                self.refresh()
                    .await
                    .map_err(|_| Code::SERVICE_UNAVAILABLE)?;
                snapshot = self
                    .installed
                    .read(now())
                    .ok_or(Code::SERVICE_UNAVAILABLE)?;
                authorize(snapshot.revision.revision).await?
            }
            reply => reply?,
        };
        if input_rule.is_some() {
            return Err(Code::FORBIDDEN);
        }
        let ctx: ExecutionContext =
            serde_json::from_value(response).map_err(|_| Code::SERVICE_UNAVAILABLE)?;
        if ctx.scope != snapshot.revision.payload.scope
            || ctx.policy_revision != snapshot.revision.revision
        {
            return Err(Code::SERVICE_UNAVAILABLE);
        }
        Ok(ctx)
    }
}
#[tokio::main]
pub async fn serve(role: &str, router: Router<Shared>) -> Result<()> {
    let client = Client::load(role)?;
    let (inventory, _) = fixture();
    let installed = Installed::new(inventory.nodes[&client.node].clone(), "control".into());
    let svc = Arc::new(Replica {
        client,
        inventory,
        installed,
        ready: AtomicBool::new(false),
    });
    let agent = svc.clone();
    let worker = tokio::spawn(async move {
        loop {
            agent
                .ready
                .store(agent.refresh().await.is_ok(), Ordering::Release);
            sleep(Duration::from_secs(3)).await;
        }
    });
    let status = svc.clone();
    let app = router
        .route("/livez", get(|| async { Code::OK }))
        .route(
            "/readyz",
            get(move || async move {
                if status.healthy() {
                    Code::OK
                } else {
                    Code::SERVICE_UNAVAILABLE
                }
            }),
        )
        .with_state(svc.clone());
    let signal = crate::shutdown::listen()?;
    let (notify, mut rx) = tokio::sync::oneshot::channel();
    let listener = TcpListener::bind("0.0.0.0:8080").await?;
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        signal.await;
        worker.abort();
        svc.ready.store(false, Ordering::Release);
        let _ = notify.send(());
    });
    let drain = async move {
        let _ = (&mut rx).await;
        sleep(Duration::from_secs(25)).await;
    };
    tokio::select! {r=std::future::IntoFuture::into_future(server)=>r?,_=drain=>return Err("drain deadline".into())}
    Ok(())
}
