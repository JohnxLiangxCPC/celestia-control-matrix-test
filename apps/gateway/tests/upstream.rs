//! TLS provider, local data listener and PostgreSQL. No paid requests or external credentials.
mod auth;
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

    draft.policies[0].principal = ORG.into();
    draft.policies[0].allow = vec!["model:review".into(), "tool:github__read_pr".into()];
    draft.policies[0].deny.clear();
    draft.routes.get_mut("review").unwrap()[0].rate_id = "text-v2".into();
    let mut secondary = draft.routes["review"][0].clone();
    secondary.model = "interrupted".into();
    secondary.rate_id = "interrupted-v2".into();
    secondary.priority = 2;
    draft.routes.get_mut("review").unwrap().push(secondary);
    draft.nodes = ["direct".into()].into();
    for name in ["anthropic", "gemini"] {
        let mut provider = draft.providers["local"].clone();
        provider.adapter = name.into();
        draft.providers.insert(name.into(), provider);
        let mut target = draft.routes["review"][0].clone();
        target.provider = name.into();
        target.model = "test-text".into();
        target.rate_id = format!("{name}-v2");
        draft.routes.insert(name.into(), vec![target]);
        draft.policies[0].allow.push(format!("model:{name}"));
    }
    let regular = draft.routes["review"][0].clone();
    let mut discounted = regular.clone();
    discounted.rate_id = "discount-v2".into();
    discounted.model = "discount".into();
    discounted.priority = 3;
    draft
        .routes
        .insert("economy".into(), vec![regular, discounted]);
    draft.policies[0].allow.push("model:economy".into());
    for kind in ["web_search", "file_search", "code_interpreter"] {
        let name = format!("hosted__{kind}");
        draft.policies[0].allow.push(format!("tool:{name}"));
        draft.tools.push(gateway_runtime::ports::registry::Binding {
            name,
            backend: "hosted".into(),
            version: "hosted-v1".into(),
        });
    }
    let node = Node {
        id: "direct".into(),
        scope: draft.scope.clone(),
        adapters: [
            "openai_compatible".into(),
            "anthropic".into(),
            "gemini".into(),
        ]
        .into(),
        bindings: [gateway_mcp::catalog::VERSION.into(), "hosted-v1".into()].into(),
    };
    let registry = Registry {
        pool: pool.clone(),
        tenant: scope,
        inventory: Inventory {
            nodes: [("direct".into(), node)].into(),
            backends: ["github".into(), "hosted".into()].into(),
            secrets: ["vault://test/mock".into()].into(),
            rates: [
                ("local".into(), "discount".into(), "discount-v2".into()),
                (
                    "anthropic".into(),
                    "test-text".into(),
                    "anthropic-v2".into(),
                ),
                ("gemini".into(), "test-text".into(), "gemini-v2".into()),
                (
                    "local".into(),
                    "interrupted".into(),
                    "interrupted-v2".into(),
                ),
                ("local".into(), "mock-text".into(), "text-v2".into()),
            ]
            .into(),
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
            permissions: vec![
                "model:economy".into(),
                "model:anthropic".into(),
                "model:gemini".into(),
                "model:review".into(),
                "tool:github__read_pr".into(),
                "tool:hosted__web_search".into(),
                "tool:hosted__file_search".into(),
                "tool:hosted__code_interpreter".into(),
            ],
            expires_ms: ((FEB + 300) * 1000) as i64,
            idempotency_key: format!("https-{expected}"),
            rotate: None,
        },
    )
    .await
    .unwrap();

    let other = KeyService {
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
            idempotency_key: format!("second-{expected}"),
            rotate: None,
        },
    )
    .await
    .unwrap();
    let restricted = KeyService {
        pool: pool.clone(),
        clock: Now,
    }
    .issue(
        scope,
        scope.org,
        Issue {
            principal: scope.org,
            permissions: vec!["model:economy".into()],
            expires_ms: ((FEB + 300) * 1000) as i64,
            idempotency_key: format!("limited-{expected}"),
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
    auth::check(&pool, scope, &binding).await;
    webhook(&pool, scope, &binding).await;
    let mut other_binding = binding.clone();
    other_binding["model"] = json!("interrupted");
    other_binding["rate_id"] = json!("interrupted-v2");
    let mut binding = binding;
    binding["hosted"] = json!({"owner":scope.project,"web_search":true,"vector_stores":["vs_allowed"],"containers":["cntr_allowed"]});
    binding["storage_deployment"] = json!(scope.org);
    binding["reviewed_reads"] = json!([{"server_label":"github","server_url":"https://read.invalid/mcp","operation":"read_pr","parameters":{"type":"object","properties":{"number":{"type":"integer"}},"required":["number"],"additionalProperties":false}}]);
    let (send, mut events) = tokio::sync::mpsc::channel::<Value>(128);
    let collector = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = collector.local_addr().unwrap();
    let handler = axum::Router::new().route(
        "/v1/traces",
        axum::routing::post(move |payload: axum::Json<Value>| async move {
            let _ = send.send(payload.0).await;
            axum::Json(json!({}))
        }),
    );
    let sink = tokio::spawn(async move { axum::serve(collector, handler).await.unwrap() });
    let mut cfg = json!({"org":ORG,"project":ORG,"node":"direct","rpm":100,"otlp_http":address,"bindings":[binding,other_binding]});
    for name in ["anthropic", "gemini"] {
        let mut translated = cfg["bindings"][1].clone();
        translated["provider"] = json!(name);
        translated["adapter"] = json!(name);
        translated["model"] = json!("test-text");
        translated["rate_id"] = json!(format!("{name}-v2"));
        cfg["bindings"].as_array_mut().unwrap().push(translated);
    }
    cfg["lowest_hold"] = json!({"economy":"USD"});
    cfg["bindings"][0]["required_alias"] = json!("review");
    let mut discount = cfg["bindings"][1].clone();
    discount["rate_id"] = json!("discount-v2");
    discount["model"] = json!("discount");
    discount["output_ceiling"] = json!(100);
    cfg["bindings"].as_array_mut().unwrap().push(discount);
    let app = gateway::upstream::router(pool.clone(), Now, &serde_json::to_vec(&cfg).unwrap())
        .await
        .unwrap();
    cfg["bindings"][0]["max_idle_connections"] = json!(17);
    assert!(
        gateway::upstream::router(pool.clone(), Now, &serde_json::to_vec(&cfg).unwrap())
            .await
            .is_err()
    );
    cfg["bindings"][0]["max_idle_connections"] = json!(0);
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
        json!({"port":port,"key":issue.plaintext.unwrap(),"second":other.plaintext.unwrap(),"limited":restricted.plaintext.unwrap()})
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
    let clean: bool = sqlx::query_scalar(
        "SELECT count(*)>=2 AND bool_and(changes::jsonb=jsonb_build_object('rule','credential'))
        FROM celestia.audit_events WHERE action='input.blocked'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(clean);
    let expected = if std::env::var("CELESTIA_TEST_SDK").as_deref() == Ok("0") {
        29_i64
    } else {
        33_i64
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
            expected + 8,
            expected + 8,
            expected,
            8,
            format!("0.{:012}", 84_000_000 * expected - 42_000_000 + 600_000_000)
        )
    );
    // The handle and hold must share a transaction. Later polls and disputed
    // receipts cannot rewrite either row, even when four reads complete together.
    let jobs: Vec<(String, String, bool, bool)> = sqlx::query_as(
        "SELECT h.job_status, r.state, h.xmin=r.xmin, cardinality(h.waiting)=0
         FROM celestia.response_handles h
         JOIN celestia.reservations r USING(org_id,project_id,reservation_id)
         WHERE r.key_id=$1 AND h.job_status IS NOT NULL ORDER BY h.job_status",
    )
    .bind(issue.id)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        jobs,
        [
            ("cancelled".into(), "pending".into(), true, true),
            ("completed".into(), "posted".into(), true, true),
        ]
    );
    let conflicts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM celestia.outbox o
         JOIN celestia.response_handles h ON h.reservation_id::text=o.payload->>'reservation_id'
         JOIN celestia.reservations r ON r.reservation_id=h.reservation_id
         WHERE r.key_id=$1 AND o.kind='usage.conflict'",
    )
    .bind(issue.id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(conflicts, 1);
    let posted:i64=sqlx::query_scalar(
        "SELECT count(*) FROM celestia.reservations r JOIN celestia.ledger_entries l USING(org_id,project_id,reservation_id)
         JOIN celestia.usage_events u ON (u.org_id,u.project_id,u.reservation_id,u.event_id)=
         (r.org_id,r.project_id,r.reservation_id,l.entry_id)
         WHERE r.key_id=$1 AND r.rate_id IN ('text-v2','interrupted-v2','anthropic-v2','gemini-v2') AND l.amount=0.000084
           AND u.input_uncached=8 AND u.input_cached=2 AND u.output=3")
        .bind(issue.id).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(posted, expected - 4);
    let tools:i64=sqlx::query_scalar("SELECT count(DISTINCT u.hosted_tool)
        FROM celestia.reservations r JOIN celestia.usage_events u USING(org_id,project_id,reservation_id)
        JOIN celestia.ledger_entries l USING(org_id,project_id,reservation_id) WHERE r.key_id=$1
        AND r.estimate=0.00948 AND u.hosted_fee=0.0002 AND l.amount=0.000284").bind(issue.id).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(tools, 3);
    let cheaper:i64=sqlx::query_scalar("SELECT count(*) FROM celestia.reservations r JOIN celestia.ledger_entries l USING(org_id,project_id,reservation_id)
        WHERE r.key_id=$1 AND r.rate_id='discount-v2' AND r.estimate=0.00464 AND l.amount=0.000042").bind(issue.id).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(cheaper, 1);
    let switched:i64=sqlx::query_scalar("SELECT count(*) FROM celestia.reservations WHERE key_id=$1 AND rate_id='interrupted-v2' AND state='posted'").bind(issue.id).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(switched, 1);
    tx.commit().await.unwrap();

    let mut slow = false;
    let mut deferred = 0;
    for _ in 0..expected + 2 {
        let sample = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let next = events.recv().await.unwrap();
                let wire = next.to_string();
                for marker in [
                    "Bearer",
                    "mock-text",
                    "lookup",
                    "opaque",
                    "question",
                    "ct.",
                    ORG,
                ] {
                    assert!(!wire.contains(marker));
                }
                let spans = &next["resourceSpans"][0]["scopeSpans"][0]["spans"];
                if spans[0]["status"]["code"] == 1 {
                    break spans.clone();
                }
            }
        })
        .await
        .unwrap();
        let spans = sample.as_array().unwrap();
        if spans.last().unwrap()["name"] == "model.background" {
            deferred += 1;
            continue;
        }
        assert_eq!(
            spans
                .iter()
                .map(|s| s["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "model.request",
                "model.authorization",
                "model.routing",
                "model.reservation",
                "model.first_output",
                "model.receiving",
                "model.settlement"
            ]
        );
        for span in &spans[1..] {
            assert_eq!(span["parentSpanId"], spans[0]["spanId"]);
            assert_eq!(span["traceId"], spans[0]["traceId"]);
        }
        let ns = |k: &str| spans[4][k].as_str().unwrap().parse::<u64>().unwrap();
        slow |= ns("endTimeUnixNano") - ns("startTimeUnixNano") >= 40_000_000;
    }
    assert_eq!(deferred, 2);
    assert!(slow);
    sink.abort();
}

async fn webhook(pool: &PgPool, scope: Tenant, binding: &Value) {
    use gateway::webhooks::Worker;
    let sink = uuid::Uuid::new_v4();
    let mut cfg = json!({"org":scope.org,"project":scope.project,"sink":sink,"ca_file":binding["ca_file"],"key_file":binding["key_file"],
        "url":format!("{}/events",binding["origin"].as_str().unwrap()),"since_unix":4102444800_i64,"kinds":["usage.conflict"]});
    let load = |settings: &Value| Worker::load(pool.clone(), settings.to_string().as_bytes());
    let worker = load(&cfg).unwrap();
    let mut tx = scope.begin(pool).await.unwrap();
    let event = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO celestia.outbox(org_id,project_id,event_id,kind,created_at,payload)
        VALUES($1,$2,$3,'usage.conflict',to_timestamp(4102444800),jsonb_build_object('reservation_id',$3::uuid,'sensitive','hidden'))")
        .bind(scope.org).bind(scope.project).bind(event).execute(&mut *tx).await.unwrap();
    // Restrict this disposable sink to its own synthetic event on repeated fixture runs.
    sqlx::query("INSERT INTO celestia.webhook_deliveries(org_id,project_id,event_id,sink,state)
        SELECT org_id,project_id,event_id,$1,'delivered' FROM celestia.outbox WHERE kind='usage.conflict' AND event_id<>$2")
        .bind(sink).bind(event).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let (a, b) = tokio::join!(worker.step(), worker.step());
    assert_ne!(a.unwrap(), b.unwrap());
    let mut tx = scope.begin(pool).await.unwrap();
    let changed=sqlx::query("UPDATE celestia.webhook_deliveries SET next_at=now() WHERE sink=$1 AND last_result='http_503' AND state='queued'")
        .bind(sink).execute(&mut *tx).await.unwrap();
    assert_eq!(changed.rows_affected(), 1);
    tx.commit().await.unwrap();
    let restarted = load(&cfg).unwrap();
    assert!(restarted.step().await.unwrap());
    assert!(!restarted.step().await.unwrap());
    let mut tx = scope.begin(pool).await.unwrap();
    let delivered:bool=sqlx::query_scalar("SELECT state='delivered' AND attempts=2 FROM celestia.webhook_deliveries WHERE sink=$1 AND event_id=$2")
        .bind(sink).bind(event).fetch_one(&mut *tx).await.unwrap();
    assert!(delivered);
    cfg["url"] = json!("http://127.0.0.1/events");
    assert!(load(&cfg).is_err());
}
