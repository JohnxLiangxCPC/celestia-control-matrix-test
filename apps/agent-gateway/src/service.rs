//! Authenticated agent ingress with a remote shared task journal.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode as Code},
    routing::{get, post},
};
use gateway_agent::{
    a2a::{Backend, Proxy},
    card::Registration,
};
use gateway_runtime::{
    cluster::{Shared, now},
    ports::{self, ErrorCode, TaskId},
};
use serde_json::{Value, json};
use uuid::Uuid;
const AGENT: &str = "review";
type Reply = Result<Json<Value>, Code>;
struct Mock;
impl Backend for Mock {
    async fn request(&self, _: &str, _: &str, rpc: Value) -> ports::Result<Value> {
        let create = rpc["method"] == "SendMessage";
        let id = if create {
            json!(Uuid::new_v4())
        } else {
            rpc["params"]["id"].clone()
        };
        let state = if create {
            "TASK_STATE_WORKING"
        } else if rpc["method"] == "CancelTask" {
            "TASK_STATE_CANCELED"
        } else {
            "TASK_STATE_COMPLETED"
        };
        let task = json!({"id":id,"contextId":"synthetic","status":{"state":state}});
        let result = if create { json!({"task":task}) } else { task };
        Ok(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
    }
}
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/agents", get(agents))
        .route("/a2a/review", post(rpc))
        .route("/api/v1/tasks", post(create))
        .route("/api/v1/tasks/{id}", get(query))
        .route("/api/v1/tasks/{id}/cancel", post(cancel))
}
fn agent(node: &str) -> Registration {
    let port = if node == "agent-1" { 18401 } else { 18402 };
    Registration {
        id: AGENT.into(),
        version: "1.0".into(),
        skills: ["pr".into()].into(),
        backend: "https://review.invalid".into(),
        credential_ref: "vault://mock".into(),
        public_url: format!("http://127.0.0.1:{port}/a2a/review"),
    }
}
async fn agents(State(s): State<Shared>, headers: HeaderMap) -> Reply {
    s.authorize(&headers, "agent", AGENT).await?;
    Ok(Json(
        json!({"data":[agent(&s.client.node).public_card(&[AGENT.into()].into())]}),
    ))
}
async fn dispatch(
    s: Shared,
    headers: HeaderMap,
    method: &str,
    params: Value,
) -> Result<ports::Record, Code> {
    let ctx = s.authorize(&headers, "agent", AGENT).await?;
    let proxy = Proxy {
        context: &ctx,
        journal: &s.client,
        backend: &Mock,
    };
    let id = || {
        params["id"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
            .map(|id| TaskId(id.to_string()))
            .ok_or(Code::UNPROCESSABLE_ENTITY)
    };
    let result = match method {
        "SendMessage" => {
            let key = headers
                .get("idempotency-key")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or(Code::UNPROCESSABLE_ENTITY)?;
            if params["message"].get("review_pr").is_some() {
                return Err(Code::UNPROCESSABLE_ENTITY);
            }
            proxy
                .send(
                    &agent(&s.client.node),
                    key,
                    params["message"].clone(),
                    now() as i64 + 300,
                )
                .await
        }
        "GetTask" => proxy.query(&id()?).await,
        "CancelTask" => proxy.cancel(&id()?).await,
        _ => return Err(Code::UNPROCESSABLE_ENTITY),
    };
    result.map_err(map_error)
}
fn map_error(e: ports::GatewayError) -> Code {
    match e.code {
        ErrorCode::RateLimited => Code::TOO_MANY_REQUESTS,
        ErrorCode::Conflict => Code::CONFLICT,
        ErrorCode::NotFound | ErrorCode::Forbidden => Code::NOT_FOUND,
        ErrorCode::InvalidContent => Code::UNPROCESSABLE_ENTITY,
        _ => Code::SERVICE_UNAVAILABLE,
    }
}
async fn create(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(Code, Json<Value>), Code> {
    if body["agent_id"] != AGENT {
        return Err(Code::NOT_FOUND);
    }
    let record = dispatch(s, headers, "SendMessage", json!({"message":body["input"]})).await?;
    Ok((Code::ACCEPTED, Json(json!(record.task))))
}
async fn query(State(s): State<Shared>, headers: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    Ok(Json(json!(
        dispatch(s, headers, "GetTask", json!({"id":id.to_string()}))
            .await?
            .task
    )))
}
async fn cancel(State(s): State<Shared>, headers: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    Ok(Json(json!(
        dispatch(s, headers, "CancelTask", json!({"id":id.to_string()}))
            .await?
            .task
    )))
}
async fn rpc(State(s): State<Shared>, headers: HeaderMap, Json(body): Json<Value>) -> Reply {
    if body["jsonrpc"] != "2.0" || body["id"].is_null() {
        return Err(Code::BAD_REQUEST);
    }
    let record = dispatch(
        s,
        headers,
        body["method"].as_str().ok_or(Code::BAD_REQUEST)?,
        body["params"].clone(),
    )
    .await?;
    let mut native = record.native.ok_or(Code::SERVICE_UNAVAILABLE)?;
    let task = if native.get("task").is_some() {
        &mut native["task"]
    } else {
        &mut native
    };
    task["id"] = json!(record.task.task_id);
    Ok(Json(
        json!({"jsonrpc":"2.0","id":body["id"],"result":native}),
    ))
}
