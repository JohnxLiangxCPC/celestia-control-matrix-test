//! Synthetic MCP and A2A transports for the isolated single-host profile.
use crate::single::Models;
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
use gateway_control::{
    identity::keys::Failure,
    store::{operations::Journal, tasks::Tasks},
};
use gateway_mcp::{
    catalog::{Catalog, Effect, Tool, VERSION},
    transport::{Access, Error, Request},
};
use gateway_runtime::ports::{self, ErrorCode, ExecutionContext, TaskId};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use uuid::Uuid;
const TOOL: &str = "github__read_pr";
const AGENT: &str = "review";
type Shared = (Arc<Models>, Arc<Mock>);
type Reply = Result<Json<Value>, Code>;

#[derive(Default)]
pub(crate) struct Mock {
    pub writes: AtomicUsize,
    pub reads: AtomicUsize,
    pub dispatches: AtomicUsize,
}
impl Backend for Mock {
    async fn request(&self, _: &str, _: &str, rpc: Value) -> ports::Result<Value> {
        let create = rpc["method"] == "SendMessage";
        let id = if create {
            self.dispatches.fetch_add(1, Ordering::Relaxed);
            let id = Uuid::new_v4();
            if crate::single::drills() && rpc["params"]["message"]["scenario"] == "cancel-race" {
                json!(format!("race-{id}"))
            } else {
                json!(id.to_string())
            }
        } else {
            rpc["params"]["id"].clone()
        };
        let race = id.as_str().is_some_and(|s| s.starts_with("race-"));
        let state = if rpc["method"] == "CancelTask" && !race {
            "TASK_STATE_CANCELED"
        } else if create {
            "TASK_STATE_WORKING"
        } else {
            "TASK_STATE_COMPLETED"
        };
        let task = json!({"id":id,"contextId":"synthetic","status":{"state":state}});
        let result = if create { json!({"task":task}) } else { task };
        Ok(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
    }
}
pub(crate) fn routes(models: Arc<Models>, mock: Arc<Mock>) -> Router {
    Router::new()
        .route("/mcp/github", post(mcp))
        .route("/api/v1/agents", get(agents))
        .route("/a2a/review", post(rpc))
        .route("/api/v1/tasks", post(create))
        .route("/api/v1/tasks/{id}", get(query))
        .route("/api/v1/tasks/{id}/cancel", post(cancel))
        .with_state((models, mock))
}
pub(super) async fn authorize(
    models: &Models,
    headers: &HeaderMap,
    kind: &str,
    name: &str,
) -> Result<ExecutionContext, Code> {
    let key = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(Code::UNAUTHORIZED)?;
    let mut ctx = models
        .keys
        .authorize(key, kind, name)
        .await
        .map_err(|e| match e {
            Failure::Unauthorized => Code::UNAUTHORIZED,
            Failure::Forbidden => Code::FORBIDDEN,
            _ => Code::SERVICE_UNAVAILABLE,
        })?;
    let snapshot = models
        .installed
        .read(jsonwebtoken::get_current_timestamp())
        .ok_or(Code::SERVICE_UNAVAILABLE)?;
    let draft = &snapshot.revision.payload;
    if ctx.scope != draft.scope {
        return Err(Code::NOT_FOUND);
    }
    let grant = format!("{kind}:{name}");
    if !draft.policies.iter().any(|p| {
        p.principal == ctx.principal_id && p.allow.contains(&grant) && !p.deny.contains(&grant)
    }) {
        return Err(Code::FORBIDDEN);
    }
    ctx.policy_revision = snapshot.revision.revision;
    Ok(ctx)
}
async fn mcp(
    State((models, mock)): State<Shared>,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Reply {
    if crate::single::drills() && message["params"]["name"] == "github__lost_write" {
        let mut ctx = authorize(&models, &headers, "tool", "github__lost_write").await?;
        ctx.request_id = headers
            .get("idempotency-key")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(Code::UNPROCESSABLE_ENTITY)?
            .to_string();
        return invoke_tool(models, mock, ctx, message, true).await;
    }
    let ctx = authorize(&models, &headers, "tool", TOOL).await?;
    mcp_for(models, mock, ctx, message).await
}
pub(super) async fn mcp_for(
    models: Arc<Models>,
    mock: Arc<Mock>,
    ctx: ExecutionContext,
    message: Value,
) -> Reply {
    invoke_tool(models, mock, ctx, message, false).await
}
async fn invoke_tool(
    models: Arc<Models>,
    mock: Arc<Mock>,
    ctx: ExecutionContext,
    message: Value,
    lost_write: bool,
) -> Reply {
    let destination = "https://github.invalid/mcp".to_string();
    let tool = Tool {
        server: "github".into(),
        operation: if lost_write { "lost_write" } else { "read_pr" }.into(),
        effect: if lost_write {
            Effect::Write
        } else {
            Effect::Read
        },
        version: VERSION.into(),
        destination: destination.clone(),
        input: json!({"type":"object","properties":{"pr":{"type":"integer"}},"required":["pr"],"additionalProperties":false}),
    };
    let tools = Catalog::build(
        ctx.scope.clone(),
        ctx.policy_revision,
        &[destination].into(),
        vec![tool],
    )
    .map_err(|_| Code::SERVICE_UNAVAILABLE)?;
    let access = Access {
        context: &ctx,
        tools: &[if lost_write {
            "github__lost_write"
        } else {
            TOOL
        }
        .into()]
        .into(),
    };
    let req = Request {
        method: message["method"].as_str().ok_or(Code::BAD_REQUEST)?,
        name: message["params"]["name"].as_str(),
        message: &message,
    };
    let result = if req.method == "tools/call" {
        if let Some(rule) =
            gateway_runtime::input::inspect(&ctx.scope, &message["params"]["arguments"])
                .map_err(|_| Code::SERVICE_UNAVAILABLE)?
        {
            gateway_control::identity::blocked(&models.keys.pool, &ctx, rule)
                .await
                .map_err(|_| Code::SERVICE_UNAVAILABLE)?;
            return Err(Code::FORBIDDEN);
        }
        tools
            .invoke(
                &access,
                &req,
                &ctx.request_id,
                &Journal(models.keys.pool.clone()),
                |_, _| async move {
                    if lost_write {
                        mock.writes.fetch_add(1, Ordering::Relaxed);
                        return Err(Error::Unavailable);
                    }
                    mock.reads.fetch_add(1, Ordering::Relaxed);
                    Ok("Synthetic PR changes documentation".into())
                },
            )
            .await
    } else {
        tools.query(&access, &req)
    };
    match result {
        Ok(v) => Ok(Json(v)),
        Err(Error::Denied) => Err(Code::FORBIDDEN),
        Err(Error::Unavailable | Error::Unknown) => Err(Code::SERVICE_UNAVAILABLE),
        Err(_) => Ok(Json(
            json!({"jsonrpc":"2.0","id":message["id"],"error":{"code":-32602,"message":"Unsupported protocol or invalid parameters"}}),
        )),
    }
}
fn agent() -> Registration {
    Registration {
        id: AGENT.into(),
        version: "1.0".into(),
        skills: ["pr".into()].into(),
        backend: "https://review.invalid".into(),
        credential_ref: "vault://mock".into(),
        public_url: "http://127.0.0.1:8080/a2a/review".into(),
    }
}
async fn agents(State((models, _)): State<Shared>, headers: HeaderMap) -> Reply {
    authorize(&models, &headers, "agent", AGENT).await?;
    Ok(Json(
        json!({"data":[agent().public_card(&[AGENT.into()].into())]}),
    ))
}
async fn dispatch(
    (models, mock): Shared,
    headers: HeaderMap,
    method: &str,
    params: Value,
) -> Result<ports::Record, Code> {
    let mut ctx = authorize(&models, &headers, "agent", AGENT).await?;
    ctx.agent_id = Some(AGENT.into());
    let tasks = Tasks(models.keys.pool.clone());
    let proxy = Proxy {
        journal: &tasks,
        context: &ctx,
        backend: mock.as_ref(),
    };
    let id = || {
        params["id"]
            .as_str()
            .map(|v| TaskId(v.into()))
            .ok_or(Code::UNPROCESSABLE_ENTITY)
    };
    let result = match method {
        "SendMessage" => {
            let key = headers
                .get("idempotency-key")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or(Code::UNPROCESSABLE_ENTITY)?;
            let review = params["message"]["review_pr"].as_u64();
            if review.is_some() {
                authorize(&models, &headers, "tool", TOOL).await?;
                authorize(&models, &headers, "model", "review").await?;
            }
            let (record, fresh) = proxy
                .send_once(
                    &agent(),
                    key,
                    params["message"].clone(),
                    jsonwebtoken::get_current_timestamp() as i64 + 300,
                )
                .await
                .map_err(map_error)?;
            if fresh && let Some(pr) = review {
                let outcome = crate::review::execute(
                    &proxy,
                    models,
                    mock.clone(),
                    headers,
                    record.clone(),
                    pr,
                )
                .await;
                if outcome.is_err() {
                    let version = record.task.version;
                    let external = record.task.upstream_id.clone();
                    proxy.apply(record,"review-failed",version,Some(json!({"id":external,"contextId":"synthetic","status":{"state":"TASK_STATE_FAILED"}})),false).await.map_err(map_error)?;
                }
                return outcome;
            }
            Ok(record)
        }
        "GetTask" => proxy.query(&id()?).await,
        "CancelTask" => {
            let record = proxy.cancel(&id()?).await.map_err(map_error)?;
            if crate::single::drills()
                && let Some(external) = record.task.upstream_id.clone()
                && external.0.starts_with("race-")
            {
                let version = record.task.version;
                proxy
                    .apply(
                        record,
                        "late-working",
                        version.saturating_sub(1),
                        Some(json!({"id":external,"status":{"state":"TASK_STATE_WORKING"}})),
                        false,
                    )
                    .await
            } else {
                Ok(record)
            }
        }
        _ => return Err(Code::UNPROCESSABLE_ENTITY),
    };
    result.map_err(map_error)
}
fn map_error(e: ports::GatewayError) -> Code {
    match e.code {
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
