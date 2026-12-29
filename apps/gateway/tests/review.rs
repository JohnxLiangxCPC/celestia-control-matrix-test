//! E10 runs an external, unprivileged synthetic runtime over a JSON-lines pipe.
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use gateway::bootstrap::ModelService;
use gateway_agent::{
    a2a::{Backend, Proxy},
    card::Registration,
    delegation::{Delegations, Denial},
};
use gateway_control::{
    config::compile,
    identity::keys::{Issue, KeyService},
    store::{Tenant, operations::Journal, tasks::Tasks},
};
use gateway_llm::router::Capabilities;
use gateway_mcp::{
    catalog::{Catalog, Effect, Tool, VERSION},
    transport::{Access, Request as Rpc},
};
use gateway_runtime::{
    ports::{
        Clock, Result, TaskState,
        registry::{Draft, Node},
    },
    snapshot::{Installed, Inventory},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::{Arc, atomic::Ordering},
};
use tower::ServiceExt;
use uuid::Uuid;

const NOW: u64 = 1769903999;
struct Test;
impl Clock for Test {
    fn now_ms(&self) -> u64 {
        NOW * 1000
    }
}
impl Backend for Test {
    async fn request(&self, _: &str, version: &str, rpc: Value) -> Result<Value> {
        assert_eq!(version, "1.0");
        assert_eq!(rpc["method"], "SendMessage");
        Ok(
            json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"task":{"id":"pr-review","contextId":"ctx","status":{"state":"TASK_STATE_WORKING"}}}}),
        )
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and Python"]
async fn e10() {
    let project: Value =
        serde_json::from_str(include_str!("../../../spec/fixtures/review/project.json")).unwrap();
    let mut draft: Draft =
        serde_json::from_str(include_str!("../../../spec/fixtures/registry/draft.json")).unwrap();
    let pool = PgPool::connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
        .await
        .unwrap();
    let tenant = Tenant {
        org: project["org_id"].as_str().unwrap().parse().unwrap(),
        project: project["project_id"].as_str().unwrap().parse().unwrap(),
    };
    let keys = KeyService {
        pool: pool.clone(),
        clock: Test,
    };
    let key = keys
        .issue(
            tenant,
            tenant.org,
            Issue {
                principal: tenant.org,
                permissions: vec![
                    "agent:review".into(),
                    "model:review-fast".into(),
                    "tool:github__read_pr".into(),
                ],
                expires_ms: ((NOW + 120) * 1000) as i64,
                idempotency_key: "review".into(),
                rotate: None,
            },
        )
        .await
        .unwrap()
        .plaintext
        .unwrap();
    let mut ctx = keys.authorize(&key, "agent", "review").await.unwrap();
    ctx.policy_revision = 1;
    let tasks = Tasks(pool.clone());
    let proxy = Proxy {
        journal: &tasks,
        backend: &Test,
        context: &ctx,
    };
    let agent = Registration {
        id: "review".into(),
        version: "1".into(),
        skills: ["review".into()].into(),
        backend: "https://runtime.invalid".into(),
        credential_ref: "vault://runtime".into(),
        public_url: "https://gateway.invalid/a2a/review".into(),
    };
    let record = proxy
        .send(
            &agent,
            "pr-7",
            json!({"messageId":"pr-7","role":"ROLE_USER","parts":[{"text":"Summarize PR 7"}]}),
            (NOW + 60) as i64,
        )
        .await
        .unwrap();
    let id = record.task.task_id.clone();
    let mut foreign = ctx.clone();
    foreign.scope.org_id = "bbbbbbbb-0000-0000-0000-000000000000".into();
    foreign.scope.project_id = foreign.scope.org_id.clone();
    let forbidden = Proxy {
        journal: &tasks,
        backend: &Test,
        context: &foreign,
    };
    assert_eq!(
        forbidden.query(&id).await.unwrap_err().code,
        gateway_runtime::ports::ErrorCode::NotFound
    );
    let mut root = ctx.clone();
    root.task_id = Some(id.clone());
    let allowed: Vec<String> = serde_json::from_value(project["allow"].clone()).unwrap();
    let mut grants = Delegations::new(root.clone(), allowed.iter().cloned().collect(), NOW + 60, 3);
    let read = grants
        .issue(
            None,
            "review",
            "tools",
            ["tool:github__read_pr".into()].into(),
            NOW,
        )
        .unwrap();
    let model = grants
        .issue(
            None,
            "review",
            "models",
            ["model:review-fast".into()].into(),
            NOW,
        )
        .unwrap();
    assert_eq!(
        grants.issue(
            Some(read),
            "review",
            "tools",
            ["tool:github__read_pr".into()].into(),
            NOW
        ),
        Err(Denial::Cycle)
    );
    assert_eq!(
        grants.verify(read, &id, "models", "tool:github__read_pr", NOW),
        Err(Denial::Scope)
    );
    assert_eq!(
        grants.verify(read, &id, "tools", "tool:github__read_pr", NOW + 60),
        Err(Denial::Expired)
    );

    let targets = draft.routes.remove("review").unwrap();
    draft.routes.insert("review-fast".into(), targets);
    draft.policies[0].principal = ctx.principal_id.clone();
    draft.policies[0].allow = allowed;
    draft.nodes = ["east".into()].into();
    let node = Node {
        id: "east".into(),
        scope: ctx.scope.clone(),
        adapters: ["openai_compatible".into()].into(),
        bindings: ["1.0".into(), "2026-07-28".into()].into(),
    };
    let inv = Inventory {
        nodes: [("east".into(), node.clone())].into(),
        secrets: ["vault://test/mock".into()].into(),
        rates: [("local".into(), "mock-text".into(), "text-v1".into())].into(),
        backends: ["github".into(), "review_backend".into()].into(),
    };
    let installed = Installed::new(node, "control".into());
    assert!(
        installed
            .apply("control", compile(draft, &inv, 1, NOW).unwrap(), &inv, NOW)
            .accepted
    );
    let mut service = ModelService::new(
        keys,
        installed,
        [(
            ("local".into(), "mock-text".into()),
            Capabilities {
                text: true,
                streaming: true,
                cancellation: true,
                max_input_bytes: 4096,
                max_output_tokens: 200,
                timeout_ms: 5000,
            },
        )]
        .into(),
        10,
    );
    service.mock_reply = "Limits retries to two attempts";
    let service = Arc::new(service);
    let tool = |op: &str, effect| Tool {
        server: "github".into(),
        operation: op.into(),
        version: VERSION.into(),
        destination: "https://github.invalid".into(),
        effect,
        input: json!({"type":"object","properties":{"pr":{"type":"integer"}},"required":["pr"],"additionalProperties":false}),
    };
    let tools = Catalog::build(
        ctx.scope.clone(),
        1,
        &["https://github.invalid".into()].into(),
        vec![
            tool("read_pr", Effect::Read),
            tool("merge_pr", Effect::Write),
        ],
    )
    .unwrap();
    let mut child = Command::new("python3")
        .arg("../../tests/e2e/review_runtime.py")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
    writeln!(writer,"{}",json!({"id":id,"trace":ctx.trace_id,"pr":7,"credentials":{"tools":read.to_string(),"models":model.to_string()}})).unwrap();
    let (mut reads, mut writes) = (0, 0);
    for _ in 0..3 {
        let req: Value = serde_json::from_str(&reader.next().unwrap().unwrap()).unwrap();
        assert_eq!(req["task"], id.0);
        assert_eq!(req["trace"], ctx.trace_id);
        let aud = req["audience"].as_str().unwrap();
        let resource = req["resource"].as_str().unwrap();
        let action = format!(
            "{}:{resource}",
            if aud == "tools" { "tool" } else { "model" }
        );
        let token = req["credential"].as_str().unwrap().parse().unwrap();
        let reply = match grants.verify(token, &id, aud, &action, NOW) {
            Err(Denial::Scope) => {
                let mut denied = root.clone();
                denied.request_id = Uuid::new_v4().to_string();
                tasks.trace(&denied, &action, "denied").await.unwrap();
                json!({"status":403})
            }
            Err(_) => panic!("unexpected denial"),
            Ok(context) if aud == "tools" => {
                let msg = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":VERSION,"io.modelcontextprotocol/clientCapabilities":{}},"name":resource,"arguments":req["payload"]}});
                let rpc = Rpc {
                    method: "tools/call",
                    name: Some(resource),
                    message: &msg,
                };
                let access = Access {
                    context: &context,
                    tools: &["github__read_pr".into()].into(),
                };
                let result = tools
                    .invoke(
                        &access,
                        &rpc,
                        &context.request_id,
                        &Journal(pool.clone()),
                        |t, args| {
                            assert_eq!(args["pr"], 7);
                            if t.effect == Effect::Read {
                                reads += 1
                            } else {
                                writes += 1
                            }
                            let text = project["pr"]["diff"].as_str().unwrap().to_owned();
                            async move { Ok(text) }
                        },
                    )
                    .await
                    .unwrap();
                tasks.trace(&context, &action, "completed").await.unwrap();
                json!({"text":result["result"]["content"][0]["text"]})
            }
            Ok(context) => {
                assert_eq!(req["payload"]["model"], resource);
                assert_eq!(
                    req["payload"]["messages"][0]["content"],
                    project["pr"]["diff"]
                );
                let request = Request::post("/v1/chat/completions")
                    .header("authorization", format!("Bearer {key}"))
                    .extension(context.clone())
                    .body(Body::from(req["payload"].to_string()))
                    .unwrap();
                let response = service.clone().routes().oneshot(request).await.unwrap();
                assert_eq!(response.status(), 200);
                let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
                let data = std::str::from_utf8(&bytes).unwrap();
                assert!(data.contains("[DONE]"));
                let chunk: Value = serde_json::from_str(
                    data.lines().next().unwrap().strip_prefix("data: ").unwrap(),
                )
                .unwrap();
                tasks.trace(&context, &action, "completed").await.unwrap();
                json!({"text":chunk["choices"][0]["delta"]["content"]})
            }
        };
        writeln!(writer, "{reply}").unwrap();
    }
    let final_reply: Value = serde_json::from_str(&reader.next().unwrap().unwrap()).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(final_reply["summary"], service.mock_reply);
    assert_eq!(
        (reads, writes, service.calls.load(Ordering::SeqCst)),
        (1, 0, 1)
    );
    let version = record.task.version;
    let completed=proxy.apply(record,"final",version,Some(json!({"id":"pr-review","contextId":"ctx","status":{"state":"TASK_STATE_COMPLETED"}})),false).await.unwrap();
    assert_eq!(completed.task.state, TaskState::Completed);
    let task_id = Uuid::parse_str(&id.0).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5),async{
        loop{
            let mut tx=tenant.begin(&pool).await.unwrap();
            let charges:Vec<String>=sqlx::query_scalar("SELECT l.amount::text FROM celestia.ledger_entries l JOIN celestia.reservations r USING(org_id,project_id,reservation_id) WHERE task_id=$1 AND reason IS NULL").bind(task_id).fetch_all(&mut *tx).await.unwrap();
            let history:Vec<String>=sqlx::query_scalar("SELECT action||'='||outcome FROM celestia.task_traces WHERE task_id=$1 AND trace_id=$2 ORDER BY action")
                .bind(task_id).bind(&ctx.trace_id).fetch_all(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(history,["model:review-fast=completed","tool:github__merge_pr=denied","tool:github__read_pr=completed"]);
            if !charges.is_empty(){assert_eq!(charges,["0.003600000000"]);break}
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
}
