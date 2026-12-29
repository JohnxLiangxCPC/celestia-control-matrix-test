use gateway_agent::{
    a2a::{Backend, Proxy},
    card::Registration,
};
use gateway_control::store::tasks::Tasks;
use gateway_runtime::ports::{ErrorCode, ExecutionContext, GatewayError, Result, TaskState};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::Mutex;

struct Mock {
    calls: Mutex<Vec<String>>,
    responses: Mutex<std::collections::VecDeque<Option<Value>>>,
}
impl Mock {
    fn new(responses: Vec<Option<Value>>) -> Self {
        Self {
            calls: Mutex::default(),
            responses: Mutex::new(responses.into()),
        }
    }
}
impl Backend for Mock {
    async fn request(&self, url: &str, version: &str, rpc: Value) -> Result<Value> {
        assert_eq!(url, "https://original.invalid");
        assert_eq!(version, "1.0");
        self.calls
            .lock()
            .unwrap()
            .push(rpc["method"].as_str().unwrap().to_string());
        let result = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap()
            .ok_or_else(|| GatewayError {
                code: ErrorCode::Unavailable,
                message: "disconnect".into(),
                request_id: "mock".into(),
                retryable: false,
            })?;
        Ok(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
    }
}
async fn setup() -> (Tasks, ExecutionContext, Registration) {
    let journal = Tasks(
        PgPool::connect(&std::env::var("CELESTIA_TEST_URL").unwrap())
            .await
            .unwrap(),
    );
    let mut ctx: ExecutionContext = serde_json::from_str(include_str!(
        "../../../spec/fixtures/contracts/ExecutionContext.json"
    ))
    .unwrap();
    let org = "aaaaaaaa-0000-0000-0000-000000000000".to_string();
    ctx.scope.org_id = org.clone();
    ctx.scope.project_id = org.clone();
    ctx.principal_id = org;
    ctx.task_id = None;
    let agent = Registration {
        id: "review".into(),
        version: "1".into(),
        skills: ["pr".into()].into(),
        backend: "https://original.invalid".into(),
        credential_ref: "vault://mock".into(),
        public_url: "https://gateway.invalid/a2a/review".into(),
    };
    (journal, ctx, agent)
}
fn task(id: &str, state: &str) -> Value {
    json!({"id":id,"contextId":"ctx","status":{"state":state}})
}
fn message() -> Value {
    json!({"messageId":"m1","role":"ROLE_USER","parts":[{"text":"read"}]})
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn direct_message_and_cancellation() {
    let (journal, ctx, agent) = setup().await;
    let fixture: Value =
        serde_json::from_str(include_str!("../../../spec/fixtures/a2a/replay.json")).unwrap();
    let direct = fixture["message"]["result"].clone();
    let mock = Mock::new(vec![
        Some(direct.clone()),
        Some(json!({"task":task("cancel","TASK_STATE_WORKING")})),
        Some(task("cancel", "TASK_STATE_CANCELED")),
    ]);
    let proxy = Proxy {
        journal: &journal,
        context: &ctx,
        backend: &mock,
    };
    let result = proxy
        .send(&agent, "direct", message(), 2000000000)
        .await
        .unwrap();
    let mut linked = ctx.clone();
    linked.request_id = uuid::Uuid::new_v4().to_string();
    linked.task_id = Some(result.task.task_id.clone());
    journal
        .trace(&linked, "agent.message", "completed")
        .await
        .unwrap();
    assert_eq!(result.native, Some(direct));
    assert_eq!(result.task.state, TaskState::Completed);
    let working = proxy
        .send(&agent, "cancel", message(), 2000000000)
        .await
        .unwrap();
    let canceled = proxy.cancel(&working.task.task_id).await.unwrap();
    assert_eq!(canceled.task.state, TaskState::Canceled);
    assert_eq!(
        *mock.calls.lock().unwrap(),
        ["SendMessage", "SendMessage", "CancelTask"]
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn e07_e08_recovery_and_terminal_conflicts() {
    use gateway_control::store::Tenant;
    let (journal, ctx, mut agent) = setup().await;
    let mock = Mock::new(vec![
        Some(json!({"task":task("original","TASK_STATE_WORKING")})),
        None,
        Some(task("original", "TASK_STATE_WORKING")),
        Some(task("original", "TASK_STATE_COMPLETED")),
    ]);
    let proxy = Proxy {
        journal: &journal,
        context: &ctx,
        backend: &mock,
    };
    let created = proxy
        .send(&agent, "repeat", message(), 2000000000)
        .await
        .unwrap();
    let id = &created.task.task_id;
    let duplicate = proxy
        .send(&agent, "repeat", message(), 2000000000)
        .await
        .unwrap();
    assert_eq!(created.task, duplicate.task);
    assert_eq!(created.native, duplicate.native);
    let conflict = proxy
        .send(&agent, "repeat", json!({"messageId":"new"}), 2000000000)
        .await
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
    agent.backend = "https://new.invalid".into();
    assert_eq!(
        proxy.query(id).await.unwrap().task.state,
        TaskState::Unknown
    );
    assert_eq!(
        proxy.query(id).await.unwrap().task.state,
        TaskState::Working
    );
    let final_task = proxy.cancel(id).await.unwrap();
    assert_eq!(final_task.task.state, TaskState::Completed);
    for _ in 0..2 {
        let late = proxy
            .apply(
                created.clone(),
                "late",
                created.task.version,
                Some(task("original", "TASK_STATE_WORKING")),
                false,
            )
            .await
            .unwrap();
        assert_eq!(late.task, final_task.task);
    }
    assert_eq!(proxy.query(id).await.unwrap().task, final_task.task);
    assert_eq!(
        *mock.calls.lock().unwrap(),
        ["SendMessage", "GetTask", "GetTask", "CancelTask"]
    );
    let tenant = Tenant {
        org: ctx.scope.org_id.parse().unwrap(),
        project: ctx.scope.project_id.parse().unwrap(),
    };
    let mut tx = tenant.begin(&journal.0).await.unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM celestia.audit_events WHERE resource::text=$1 AND action='task.stale'")
        .bind(&id.0).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(count, 1);
    tx.commit().await.unwrap();
}
