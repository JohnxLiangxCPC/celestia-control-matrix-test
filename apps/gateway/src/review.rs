//! Scoped in-process equivalent of the synthetic external review runtime.
use crate::{
    single::Models,
    synthetic::{self, Mock},
};
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode as Code},
};
use gateway_agent::{a2a::Proxy, delegation::Delegations};
use gateway_control::store::tasks::Tasks;
use gateway_mcp::catalog::VERSION;
use gateway_runtime::ports::{Record, TaskState};
use jsonwebtoken::get_current_timestamp as now;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const FAILED: Code = Code::SERVICE_UNAVAILABLE;

pub(super) async fn execute(
    proxy: &Proxy<'_, Tasks, Mock>,
    models: Arc<Models>,
    mock: Arc<Mock>,
    headers: HeaderMap,
    record: Record,
    pr: u64,
) -> Result<Record, Code> {
    if record.task.state != TaskState::Working {
        return Err(FAILED);
    }
    let external = record.task.upstream_id.clone().ok_or(FAILED)?;
    let version = record.task.version;
    let task = record.task.task_id.clone();
    let mut root = proxy.context.clone();
    root.task_id = Some(task.clone());
    root.agent_id = None;
    let read = "tool:github__read_pr";
    let model = "model:review";
    let merge = "tool:github__merge_pr";
    let mut delegation = Delegations::new(
        root.clone(),
        [read.into(), model.into()].into(),
        now() + 60,
        2,
    );
    let mut issue = |name: &str, grant: &str| {
        delegation
            .issue(None, "review", name, [grant.to_owned()].into(), now())
            .map_err(|_| Code::FORBIDDEN)
    };
    let tools = issue("tools", read)?;
    let models_token = issue("models", model)?;
    let author = synthetic::authorize(&models, &headers, "tool", "github__read_pr").await?;
    if author.key_id != root.key_id || author.policy_revision != root.policy_revision {
        return Err(Code::FORBIDDEN);
    }
    let ctx = delegation
        .verify(tools, &task, "tools", read, now())
        .map_err(|_| Code::FORBIDDEN)?;
    let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"_meta":{"io.modelcontextprotocol/clientCapabilities":{},"io.modelcontextprotocol/protocolVersion":VERSION},"name":"github__read_pr","arguments":{"pr":pr}}});
    let result = synthetic::mcp_for(models.clone(), mock, ctx.clone(), message).await?;
    proxy
        .journal
        .trace(&ctx, read, "completed")
        .await
        .map_err(|_| FAILED)?;
    let input = &result.0["result"]["content"][0]["text"];
    let ctx = delegation
        .verify(models_token, &task, "models", model, now())
        .map_err(|_| Code::FORBIDDEN)?;
    let request = Request::post("/v1/chat/completions")
        .header(
            "authorization",
            headers.get("authorization").ok_or(Code::UNAUTHORIZED)?,
        )
        .extension(ctx.clone())
        .body(Body::from(
            json!({"model":"review","stream":true,"messages":[{"role":"user","content":input}]})
                .to_string(),
        ))
        .map_err(|_| FAILED)?;
    let response = models.routes().oneshot(request).await.map_err(|_| FAILED)?;
    if !response.status().is_success() {
        return Err(response.status());
    }
    let bytes = to_bytes(response.into_body(), 8192)
        .await
        .map_err(|_| FAILED)?;
    let stream = std::str::from_utf8(&bytes).map_err(|_| FAILED)?;
    if !stream.contains("data: [DONE]") {
        return Err(FAILED);
    }
    let chunk: Value = serde_json::from_str(
        stream
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("data: "))
            .ok_or(FAILED)?,
    )
    .map_err(|_| FAILED)?;
    let summary = chunk["choices"][0]["delta"]["content"]
        .as_str()
        .ok_or(FAILED)?;
    proxy
        .journal
        .trace(&ctx, model, "completed")
        .await
        .map_err(|_| FAILED)?;
    if delegation
        .verify(tools, &task, "tools", merge, now())
        .is_ok()
    {
        return Err(FAILED);
    }
    root.request_id = Uuid::new_v4().to_string();
    proxy
        .journal
        .trace(&root, merge, "denied")
        .await
        .map_err(|_| FAILED)?;
    proxy.apply(record,"review-completed",version,Some(json!({"id":external,"contextId":"synthetic","status":{"state":"TASK_STATE_COMPLETED"},"artifacts":[{"artifactId":"summary","parts":[{"text":summary}]}]})),false).await.map_err(|_|FAILED)
}
