//! TLS provider, local data listener and PostgreSQL. No paid requests or external credentials.
use gateway_control::{
    config::publish::Registry,
    identity::keys::{Issue, KeyService},
    store::Tenant,
};
use gateway_runtime::{
    ports::{
        Clock,
        registry::{Draft, Node},
    },
    snapshot::Inventory,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    time::Duration,
};

const ORG: &str = "aaaaaaaa-0000-0000-0000-000000000000";
const FEB: u64 = 1_769_904_000;
struct Now;
impl Clock for Now {
    fn now_ms(&self) -> u64 {
        FEB * 1000
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL and OpenSSL"]
async fn authenticated_provider() {
    let pool = PgPool::connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let scope = Tenant {
        org: ORG.parse().unwrap(),
        project: ORG.parse().unwrap(),
    };
    let mut draft: Draft =
        serde_json::from_str(include_str!("../../../spec/fixtures/registry/draft.json")).unwrap();
    draft.agents.clear();
    draft.tools.clear();
    draft.policies[0].principal = ORG.into();
    draft.policies[0].allow = vec!["model:review".into()];
    draft.policies[0].deny.clear();
    draft.routes.get_mut("review").unwrap()[0].rate_id = "text-v2".into();
    draft.nodes = ["direct".into()].into();
    let node = Node {
        id: "direct".into(),
        scope: draft.scope.clone(),
        adapters: ["openai_compatible".into()].into(),
        bindings: Default::default(),
    };
    let registry = Registry {
        pool: pool.clone(),
        tenant: scope,
        inventory: Inventory {
            nodes: [("direct".into(), node)].into(),
            secrets: ["vault://test/mock".into()].into(),
            rates: [("local".into(), "mock-text".into(), "text-v2".into())].into(),
            ..Default::default()
        },
    };
    let mut tx = scope.begin(&pool).await.unwrap();
    let expected: i64 =
        sqlx::query_scalar("SELECT coalesce(max(revision),0) FROM celestia.revisions")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    registry
        .publish(scope.org, draft, expected as u64, FEB)
        .await
        .unwrap();
    let issue = KeyService {
        pool: pool.clone(),
        clock: Now,
    }
    .issue(
        scope,
        scope.org,
        Issue {
            principal: scope.org,
            permissions: vec!["model:review".into()],
            expires_ms: ((FEB + 300) * 1000) as i64,
            idempotency_key: format!("https-{expected}"),
            rotate: None,
        },
    )
    .await
    .unwrap();

    let mut child = Command::new("python3")
        .arg("../../tests/e2e/provider.py")
        .env_remove("CELESTIA_TEST_URL")
        .env_remove("POSTGRES_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let binding: Value = serde_json::from_str(&line).unwrap();
    let mut cfg = json!({"org":ORG,"project":ORG,"node":"direct","rpm":100,"bindings":[binding]});
    let app = gateway::upstream::router(pool.clone(), Now, &serde_json::to_vec(&cfg).unwrap())
        .await
        .unwrap();
    cfg["bindings"][0]["origin"] = json!("http://127.0.0.1");
    assert!(
        gateway::upstream::router(pool.clone(), Now, &serde_json::to_vec(&cfg).unwrap())
            .await
            .is_err()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        json!({"port":port,"key":issue.plaintext.unwrap()})
    )
    .unwrap();
    let result = tokio::task::spawn_blocking(move || {
        use wait_timeout::ChildExt;
        child
            .wait_timeout(Duration::from_secs(60))
            .unwrap()
            .unwrap_or_else(|| {
                child.kill().unwrap();
                child.wait().unwrap()
            })
    })
    .await
    .unwrap();
    assert!(result.success());
    server.abort();

    let mut tx = scope.begin(&pool).await.unwrap();
    let expected = if std::env::var("CELESTIA_TEST_SDK").as_deref() == Ok("0") {
        9_i64
    } else {
        13_i64
    };
    let totals:(i64,i64,i64,i64,String)=sqlx::query_as(
        "SELECT count(DISTINCT r.attempt_id),count(DISTINCT r.request_id),
            count(*) FILTER(WHERE r.state='posted'),count(*) FILTER(WHERE r.state='pending'),sum(l.amount)::text
         FROM celestia.reservations r LEFT JOIN celestia.ledger_entries l USING(org_id,project_id,reservation_id)
         WHERE r.key_id=$1")
        .bind(issue.id).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(
        totals,
        (
            expected + 5,
            expected + 5,
            expected,
            5,
            format!("0.{:012}", 84_000_000 * expected)
        )
    );
    let posted:i64=sqlx::query_scalar(
        "SELECT count(*) FROM celestia.reservations r JOIN celestia.ledger_entries l USING(org_id,project_id,reservation_id)
         JOIN celestia.usage_events u ON (u.org_id,u.project_id,u.reservation_id,u.event_id)=
         (r.org_id,r.project_id,r.reservation_id,l.entry_id)
         WHERE r.key_id=$1 AND r.rate_id='text-v2' AND l.amount=0.000084
           AND u.input_uncached=8 AND u.input_cached=2 AND u.output=3")
        .bind(issue.id).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(posted, expected);
}
