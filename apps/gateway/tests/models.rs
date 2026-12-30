use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use gateway::bootstrap::ModelService;
use gateway_control::{
    config::compile,
    identity::keys::{Issue, KeyService},
    store::Tenant,
};
use gateway_llm::router::Capabilities;
use gateway_runtime::{
    ports::{
        Clock,
        registry::{Draft, Node, Target},
    },
    snapshot::{Installed, Inventory},
};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::sync::{Arc, atomic::Ordering};
use tower::ServiceExt;

const ORG: &str = "bbbbbbbb-0000-0000-0000-000000000000";
const FEB: u64 = 1_769_904_000;
struct Now;
impl Clock for Now {
    fn now_ms(&self) -> u64 {
        FEB * 1000
    }
}

async fn call(router: &Router, key: &str, alias: Option<&str>, stream: bool) -> (u16, String) {
    let request=match alias{
        None=>Request::get("/v1/models").body(Body::empty()).unwrap(),
        Some(name)=>Request::post("/v1/chat/completions").body(Body::from(json!({"model":name,"stream":stream,"messages":[{"role":"user","content":"synthetic"}]}).to_string())).unwrap()
    };
    let mut request = request;
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {key}").parse().unwrap());
    request.headers_mut().insert(
        "x-org-id",
        "aaaaaaaa-0000-0000-0000-000000000000".parse().unwrap(),
    );
    let response = router.clone().oneshot(request).await.unwrap();
    (
        response.status().as_u16(),
        String::from_utf8(to_bytes(response.into_body(), 8192).await.unwrap().to_vec()).unwrap(),
    )
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn authenticated_catalog_and_chat() {
    let checkouts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&checkouts);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let scope = Tenant {
        org: ORG.parse().unwrap(),
        project: ORG.parse().unwrap(),
    };
    let keys = KeyService {
        pool: pool.clone(),
        clock: Now,
    };
    let issued = keys
        .issue(
            scope,
            scope.org,
            Issue {
                principal: scope.org,
                permissions: vec![
                    "model:review".into(),
                    "model:broken".into(),
                    "model:denied".into(),
                ],
                expires_ms: ((FEB + 60) * 1000) as i64,
                idempotency_key: "models".into(),
                rotate: None,
            },
        )
        .await
        .unwrap();
    let key = issued.plaintext.unwrap();
    let mut draft: Draft =
        serde_json::from_str(include_str!("../../../spec/fixtures/registry/draft.json")).unwrap();
    draft.scope.org_id = ORG.into();
    draft.scope.project_id = ORG.into();
    draft.policies[0].principal = ORG.into();
    draft.policies[0].allow = vec![
        "model:review".into(),
        "model:hidden".into(),
        "model:broken".into(),
    ];
    draft.nodes = ["east".into()].into();
    draft.agents.clear();
    draft.tools.clear();
    let target = |name: &str, rate: &str, priority| Target {
        provider: "local".into(),
        model: name.into(),
        rate_id: rate.into(),
        priority,
        weight: 1,
    };
    let normal = target("mock-text", "text-v2", 2);
    draft.routes.insert("hidden".into(), vec![normal.clone()]);
    // Many aliases are permitted for the principal but absent on this key.
    draft.routes.insert("denied".into(), vec![normal.clone()]);
    draft.policies[0].deny.push("model:denied".into());
    for i in 0..60 {
        let name = format!("extra-{i}");
        draft.policies[0].allow.push(format!("model:{name}"));
        draft.routes.insert(name, vec![normal.clone()]);
    }

    draft.routes.insert(
        "broken".into(),
        vec![target("interrupted", "interrupted-v2", 1), normal.clone()],
    );
    draft.routes.insert(
        "review".into(),
        vec![target("offline", "offline-v2", 1), normal],
    );
    assert_eq!(draft.routes.len(), 64);
    let node = Node {
        id: "east".into(),
        scope: draft.scope.clone(),
        adapters: ["openai_compatible".into()].into(),
        bindings: Default::default(),
    };
    let targets = draft.routes.values().flatten();
    let inv = Inventory {
        nodes: [("east".into(), node.clone())].into(),
        secrets: ["vault://test/mock".into()].into(),
        rates: targets
            .clone()
            .map(|t| (t.provider.clone(), t.model.clone(), t.rate_id.clone()))
            .collect(),
        ..Default::default()
    };
    let catalog = targets
        .map(|t| {
            (
                (t.provider.clone(), t.model.clone()),
                Capabilities {
                    streaming: true,
                    text: true,
                    cancellation: true,
                    max_input_bytes: 65536,
                    max_output_tokens: 200,
                    timeout_ms: 5000,
                },
            )
        })
        .collect();
    let envelope = compile(draft, &inv, 1, FEB).unwrap();
    let installed = Installed::new(node, "control".into());
    assert!(installed.apply("control", envelope, &inv, FEB).accepted);
    let svc = Arc::new(ModelService::new(keys, installed, catalog, 3));
    let app = svc.clone().routes();
    assert_eq!(call(&app, "unknown", None, false).await.0, 401);
    let before = checkouts.load(Ordering::SeqCst);
    let (status, models) = call(&app, &key, None, false).await;
    assert_eq!(checkouts.load(Ordering::SeqCst) - before, 1);
    assert_eq!(status, 200);
    assert!(models.contains("review") && !models.contains("hidden"));
    let list: serde_json::Value = serde_json::from_str(&models).unwrap();
    assert_eq!(list["data"].as_array().unwrap().len(), 2);
    assert_eq!(call(&app, &key, Some("hidden"), false).await.0, 403);
    assert_eq!(call(&app, &key, Some("denied"), false).await.0, 403);
    assert_eq!(svc.calls.load(Ordering::SeqCst), 0);
    let (status, reply) = call(&app, &key, Some("review"), false).await;
    assert_eq!(status, 200);
    assert!(reply.contains("hello"));
    let mut tx = scope.begin(&pool).await.unwrap();
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM celestia.reservations WHERE key_id=$1 ORDER BY state",
    )
    .bind(issued.id)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(states, ["posted", "released"]);
    tx.commit().await.unwrap();

    let (status, stream) = call(&app, &key, Some("review"), true).await;
    assert_eq!(status, 200);
    assert!(stream.contains("hello") && stream.contains("[DONE]"));
    let (status, partial) = call(&app, &key, Some("broken"), true).await;
    assert_eq!(status, 200);
    assert!(partial.contains("hello") && !partial.contains("[DONE]"));
    assert_eq!(call(&app, &key, Some("review"), false).await.0, 429);
    assert_eq!(svc.calls.load(Ordering::SeqCst), 3);

    // Streaming settlement runs independently of client reads.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let mut tx = scope.begin(&pool).await.unwrap();
            let states: Vec<String> = sqlx::query_scalar(
                "SELECT state FROM celestia.reservations WHERE key_id=$1 ORDER BY state",
            )
            .bind(issued.id)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            if states == ["pending", "posted", "posted", "released", "released"] {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("usage did not converge");
    let mut tx = scope.begin(&pool).await.unwrap();
    let totals: (i64, String) = sqlx::query_as(
        "SELECT count(*),sum(amount)::text FROM celestia.ledger_entries
        JOIN celestia.reservations USING(org_id,project_id,reservation_id) WHERE key_id=$1",
    )
    .bind(issued.id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(totals, (2, "0.014400000000".into()));
    tx.commit().await.unwrap();
    let admin = KeyService {
        pool: pool.clone(),
        clock: Now,
    };
    admin.revoke(scope, scope.org, issued.id).await.unwrap();
    assert_eq!(call(&app, &key, None, false).await.0, 401);
    assert_eq!(svc.calls.load(Ordering::SeqCst), 3);
}
