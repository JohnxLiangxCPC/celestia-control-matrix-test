//! Scoped model ingress. Outbound calls require an explicit operator binding.
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use gateway_control::{
    identity::keys::{Failure, KeyService},
    quota::{Error, Ledger, reserve::Hold},
    store::Tenant,
};
use gateway_llm::{
    inference::relay,
    providers::openai_compatible::{MAX_REQUEST_BYTES, validate},
    router::{self, Catalog},
    sse::Event,
};
use gateway_runtime::{
    ports::{Clock, ExecutionContext, TokenUsage, registry::Envelope},
    snapshot::Installed,
};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::mpsc;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use uuid::Uuid;

pub struct ModelService<C> {
    pub(crate) keys: KeyService<C>,
    pub(crate) installed: Installed,
    pub(crate) exporter: crate::upstream::telemetry::Exporter,
    pub(crate) upstreams: Option<crate::upstream::Bindings>,
    catalog: Catalog,
    rates: Mutex<HashMap<String, (u64, u32)>>,
    rpm: u32,
    pub calls: AtomicUsize,
    pub mock_reply: &'static str,
}

struct ApiError(StatusCode, &'static str);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"error":{"code":self.1,"message":self.1,"type":"gateway_error"}})),
        )
            .into_response()
    }
}
const UNAUTHORIZED: ApiError = ApiError(StatusCode::UNAUTHORIZED, "invalid_key");
const FORBIDDEN: ApiError = ApiError(StatusCode::FORBIDDEN, "forbidden");
const UNAVAILABLE: ApiError = ApiError(StatusCode::SERVICE_UNAVAILABLE, "no_safe_route");

fn token(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(UNAUTHORIZED)
}

impl<C: Clock + Send + Sync + 'static> ModelService<C> {
    pub fn new(keys: KeyService<C>, installed: Installed, catalog: Catalog, rpm: u32) -> Self {
        Self {
            keys,
            installed,
            upstreams: None,
            exporter: Default::default(),
            catalog,
            rates: Mutex::default(),
            rpm,
            calls: AtomicUsize::new(0),
            mock_reply: "hello",
        }
    }
    pub fn routes(self: Arc<Self>) -> Router {
        let mut router = Router::new().route("/v1/models", get(models::<C>));
        if self.upstreams.is_some() {
            router = router
                .route("/v1/responses", post(responses::<C>))
                .route("/v1/responses/{id}", get(get_response::<C>))
                .route("/v1/responses/{id}/cancel", post(cancel_response::<C>));
        }
        router
            .route("/v1/chat/completions", post(chat::<C>))
            .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
            .with_state(self)
    }
    fn current(&self) -> Result<Arc<Envelope>, ApiError> {
        self.installed
            .read(self.keys.clock.now_ms() / 1000)
            .ok_or(UNAVAILABLE)
    }
    async fn permission(
        &self,
        key: &str,
        alias: &str,
        env: &Envelope,
    ) -> Result<ExecutionContext, ApiError> {
        let context = self
            .keys
            .authorize(key, "model", alias)
            .await
            .map_err(|e| match e {
                Failure::Unauthorized => UNAUTHORIZED,
                Failure::Forbidden => FORBIDDEN,
                _ => UNAVAILABLE,
            })?;
        let draft = &env.revision.payload;
        if context.scope != draft.scope {
            return Err(ApiError(StatusCode::NOT_FOUND, "not_found"));
        }
        let permission = format!("model:{alias}");
        if !draft.policies.iter().any(|p| {
            p.principal == context.principal_id
                && p.allow.contains(&permission)
                && !p.deny.contains(&permission)
        }) {
            return Err(FORBIDDEN);
        }
        Ok(context)
    }
    fn limit(&self, key: &str) -> Result<(), ApiError> {
        let minute = self.keys.clock.now_ms() / 60000;
        let mut counters = self.rates.lock().map_err(|_| UNAVAILABLE)?;
        counters.retain(|_, (m, _)| *m == minute);
        let (_, count) = counters.entry(key.into()).or_insert((minute, 0));
        if *count >= self.rpm {
            return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "rate_limited"));
        }
        *count += 1;
        Ok(())
    }
}

async fn models<C: Clock + Send + Sync + 'static>(
    State(service): State<Arc<ModelService<C>>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let key = token(&headers)?;
    let snapshot = service.current()?;
    let mut visible = vec![];
    for alias in snapshot.revision.payload.routes.keys() {
        match service.permission(key, alias, &snapshot).await {
            Ok(_) => visible.push(json!({"object":"model","id":alias})),
            Err(ApiError(StatusCode::FORBIDDEN, _)) => (),
            Err(e) => return Err(e),
        }
    }
    Ok(Json(json!({"object":"list","data":visible})).into_response())
}

async fn chat<C: Clock + Send + Sync + 'static>(
    State(service): State<Arc<ModelService<C>>>,
    headers: HeaderMap,
    delegated: Option<axum::Extension<ExecutionContext>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let payload = match validate(&body) {
        Ok(p) => p,
        Err(e) => return Ok(e.into_response()),
    };
    infer(service, headers, delegated, body.len(), payload, false).await
}

async fn responses<C: Clock + Send + Sync + 'static>(
    State(service): State<Arc<ModelService<C>>>,
    headers: HeaderMap,
    delegated: Option<axum::Extension<ExecutionContext>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let payload = gateway_llm::responses::validate(&body)
        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_response_request"))?;
    infer(service, headers, delegated, body.len(), payload, true).await
}

async fn get_response<C: Clock + Send + Sync + 'static>(
    State(service): State<Arc<ModelService<C>>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    job(service, headers, id, false).await
}
async fn cancel_response<C: Clock + Send + Sync + 'static>(
    State(service): State<Arc<ModelService<C>>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    job(service, headers, id, true).await
}

async fn job<C: Clock + Send + Sync + 'static>(
    service: Arc<ModelService<C>>,
    headers: HeaderMap,
    id: String,
    cancel: bool,
) -> Result<Response, ApiError> {
    let missing = || ApiError(StatusCode::NOT_FOUND, "response_not_found");
    if !gateway_llm::responses::response_id(&id) {
        return Err(missing());
    }
    let key = token(&headers)?;
    let snapshot = service.current()?;
    let draft = &snapshot.revision.payload;
    // Verify the key against a current grant before resolving any stored identifier.
    let mut ctx = None;
    for alias in draft.routes.keys() {
        match service.permission(key, alias, &snapshot).await {
            Ok(c) => {
                ctx = Some(c);
                break;
            }
            Err(ApiError(StatusCode::FORBIDDEN, _)) => continue,
            Err(e) => return Err(e),
        }
    }
    let ctx = ctx.ok_or(FORBIDDEN)?;
    service.limit(&ctx.key_id)?;
    let key_id = ctx.key_id.parse().map_err(|_| UNAVAILABLE)?;
    let ledger = Ledger {
        pool: service.keys.pool.clone(),
        tenant: Tenant {
            org: ctx.scope.org_id.parse().map_err(|_| UNAVAILABLE)?,
            project: ctx.scope.project_id.parse().map_err(|_| UNAVAILABLE)?,
        },
    };
    let handle = crate::upstream::history::lookup(&ledger, &id, &ctx.principal_id, key_id, None)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or_else(missing)?;
    service.permission(key, &handle.alias, &snapshot).await?;
    if handle.remote.is_some() || cancel && handle.status.is_none() {
        return Err(missing());
    }
    let bindings = service.upstreams.as_ref().ok_or(UNAVAILABLE)?;
    let endpoint = draft
        .routes
        .get(&handle.alias)
        .ok_or_else(missing)?
        .iter()
        .filter_map(|t| bindings.resolve(draft, t))
        .find(|e| handle.matches(e))
        .ok_or(UNAVAILABLE)?;
    if let Some(grant) = endpoint.required_alias() {
        service.permission(key, grant, &snapshot).await?;
    }
    Ok(
        crate::upstream::background::fetch(&endpoint, &ledger, &handle, &id, key_id, cancel)
            .await
            .unwrap_or_else(IntoResponse::into_response),
    )
}

async fn infer<C: Clock + Send + Sync + 'static>(
    service: Arc<ModelService<C>>,
    headers: HeaderMap,
    delegated: Option<axum::Extension<ExecutionContext>>,
    size: usize,
    payload: serde_json::Value,
    responses: bool,
) -> Result<Response, ApiError> {
    let mut trace = service.exporter.start();
    let alias = payload["model"].as_str().ok_or(FORBIDDEN)?;
    let stream = payload["stream"].as_bool().unwrap_or(false);
    let snapshot = service.current()?;
    let mut context = service
        .permission(token(&headers)?, alias, &snapshot)
        .await?;
    // Only the gateway can attach a verified delegation extension.
    if let Some(axum::Extension(parent)) = delegated {
        if parent.scope != context.scope
            || parent.principal_id != context.principal_id
            || parent.key_id != context.key_id
        {
            return Err(FORBIDDEN);
        }
        context = parent;
    }
    service.limit(&context.key_id)?;
    if let Some(rule) =
        gateway_runtime::input::inspect(&context.scope, &payload).map_err(|_| UNAVAILABLE)?
    {
        gateway_control::identity::blocked(&service.keys.pool, &context, rule)
            .await
            .map_err(|_| UNAVAILABLE)?;
        return Err(ApiError(StatusCode::FORBIDDEN, "input_blocked"));
    }
    if let Some(t) = &mut trace {
        t.identify(&context.trace_id);
        t.mark("model.authorization");
    }
    let targets = snapshot
        .revision
        .payload
        .routes
        .get(alias)
        .ok_or(UNAVAILABLE)?;
    let request = Uuid::parse_str(&context.request_id).map_err(|_| UNAVAILABLE)?;
    let key_id = context.key_id.parse().map_err(|_| UNAVAILABLE)?;
    let tenant = Tenant {
        org: context.scope.org_id.parse().map_err(|_| UNAVAILABLE)?,
        project: context.scope.project_id.parse().map_err(|_| UNAVAILABLE)?,
    };
    let ledger = Ledger {
        pool: service.keys.pool.clone(),
        tenant,
    };
    let task = context
        .task_id
        .as_ref()
        .map(|v| Uuid::parse_str(&v.0))
        .transpose()
        .map_err(|_| FORBIDDEN)?;
    let store = responses && payload["store"] == true;
    let previous = if let Some(id) = payload["previous_response_id"].as_str() {
        let handle =
            crate::upstream::history::lookup(&ledger, id, &context.principal_id, key_id, task)
                .await
                .map_err(|_| UNAVAILABLE)?
                .filter(|h| {
                    h.alias == alias
                        && h.posted
                        && matches!(h.status.as_deref(), None | Some("completed" | "incomplete"))
                })
                .ok_or(ApiError(StatusCode::NOT_FOUND, "response_not_found"))?;
        if handle.remote.is_none() {
            gateway_llm::responses::continuation(&payload, &handle.waiting)
                .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid_continuation"))?;
        }
        Some(handle)
    } else {
        None
    };
    let remote = match crate::upstream::remote::Remote::parse(&payload, previous.as_ref()) {
        Ok(r) => r,
        Err(e) => return Ok(e.into_response()),
    };
    if let Some(r) = &remote
        && (!r.allowed(&context, &snapshot.revision.payload)
            || service
                .keys
                .authorize(token(&headers)?, "tool", &r.name())
                .await
                .is_err())
    {
        return Err(FORBIDDEN);
    }
    let hosted = crate::upstream::hosted::Tool::parse(&payload);
    if let Some(tool) = &hosted
        && (!tool.allowed(&context, &snapshot.revision.payload)
            || service
                .keys
                .authorize(token(&headers)?, "tool", &tool.name())
                .await
                .is_err())
    {
        return Err(FORBIDDEN);
    }
    let eligible: Vec<_>;
    let targets = if let Some(bindings) = &service.upstreams {
        let currency = bindings.lowest_hold.get(alias);
        let cap = payload["max_output_tokens"].as_u64().map(|n| n as u32);
        let mut choices = Vec::new();
        let mut compatible = false;
        let mut forbidden = false;
        let now = (service.keys.clock.now_ms() / 1000) as i64;
        for t in targets {
            let Some(e) = bindings.resolve(&snapshot.revision.payload, t) else {
                continue;
            };
            let (input, max) = e.ceilings();
            let output = cap.unwrap_or(max);
            if !e.supports(responses, &payload) || output > max {
                continue;
            }
            compatible = true;
            if !e.health.ready(key_id)
                || store && !e.storage()
                || remote.as_ref().is_some_and(|r| !r.matches(&e))
                || previous.as_ref().is_some_and(|h| !h.matches(&e))
            {
                continue;
            }
            if let Some(extra) = e.required_alias()
                && extra != alias
            {
                if task.is_some() {
                    continue;
                }
                match service.permission(token(&headers)?, extra, &snapshot).await {
                    Ok(_) => (),
                    Err(ApiError(StatusCode::FORBIDDEN, _)) => {
                        forbidden = true;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            let fee = if let Some(tool) = &hosted {
                if !tool.matches(&e) {
                    continue;
                }
                let Some(amount) = ledger
                    .tool_price(&t.rate_id, &tool.kind)
                    .await
                    .map_err(|_| UNAVAILABLE)?
                else {
                    continue;
                };
                amount
            } else {
                gateway_control::quota::Amount::ZERO
            };
            let cost = if let Some(currency) = currency {
                let Some(quote) = ledger
                    .active_bound(t, currency, now, input, output)
                    .await
                    .map_err(|_| UNAVAILABLE)?
                else {
                    continue;
                };
                quote.checked_add(fee).ok_or(UNAVAILABLE)?
            } else {
                gateway_control::quota::Amount::ZERO
            };
            choices.push((cost, t));
        }
        if choices.is_empty() {
            if forbidden {
                return Err(FORBIDDEN);
            }
            if !compatible {
                return Err(ApiError(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "unsupported_capability",
                ));
            }
            return Err(UNAVAILABLE);
        }
        // Existing priority and weight still break ties. No request field selects a tier.
        let best = choices
            .iter()
            .map(|(cost, _)| *cost)
            .min()
            .ok_or(UNAVAILABLE)?;
        eligible = choices
            .into_iter()
            .filter(|(cost, _)| *cost == best)
            .map(|(_, t)| t.clone())
            .collect();
        &eligible
    } else {
        targets
    };
    let routes = router::plan(
        targets,
        &service.catalog,
        stream,
        size,
        request.as_u128() as u64,
    )
    .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "unsupported_capability"))?;
    for target in routes {
        let caps = service
            .catalog
            .get(&(target.provider.clone(), target.model.clone()))
            .ok_or(UNAVAILABLE)?;
        let endpoint = match &service.upstreams {
            Some(bindings) => Some(
                bindings
                    .resolve(&snapshot.revision.payload, target)
                    .ok_or(UNAVAILABLE)?,
            ),
            None => None,
        };
        let (input, output) = endpoint
            .as_ref()
            .map(|e| e.ceilings())
            .unwrap_or((1000, 200));
        let output = if responses {
            payload["max_output_tokens"]
                .as_u64()
                .map(|x| x as u32)
                .unwrap_or(output)
        } else {
            output
        };
        if caps.max_output_tokens < output {
            return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "output_limit"));
        }
        let permit = if let Some(endpoint) = &endpoint {
            let Some(permit) = endpoint.health.acquire(key_id) else {
                continue;
            };
            Some(permit)
        } else {
            None
        };
        if let Some(t) = &mut trace {
            t.mark("model.routing");
        }
        let attempt = Uuid::new_v4();
        let fee = if let Some(tool) = &hosted {
            ledger
                .tool_price(&target.rate_id, &tool.kind)
                .await
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)?
        } else {
            gateway_control::quota::Amount::ZERO
        };
        let hold = Hold {
            request,
            attempt,
            key: Some(key_id),
            task,
            rate: target.rate_id.clone(),
            estimate: ledger
                .upper_bound(
                    &target.rate_id,
                    &target.provider,
                    &target.model,
                    input,
                    output,
                )
                .await
                .map_err(|_| UNAVAILABLE)?
                .checked_add(fee)
                .ok_or(UNAVAILABLE)?,
        };
        let id = ledger
            .reserve(&hold, (service.keys.clock.now_ms() / 1000) as i64)
            .await
            .map_err(|e| match e {
                Error::Exhausted => ApiError(StatusCode::TOO_MANY_REQUESTS, "budget_exceeded"),
                _ => UNAVAILABLE,
            })?;
        if let (Some(endpoint), Some(permit)) = (endpoint, permit) {
            service.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(t) = &mut trace {
                t.mark("model.reservation");
            }
            let call = crate::upstream::Call {
                hosted,
                remote,
                context,
                trace,
                endpoint,
                permit,
                ledger,
                id,
                payload,
                responses,
                output,
            };
            return Ok(call.run().await.unwrap_or_else(IntoResponse::into_response));
        }
        if target.model == "offline" {
            // Local transport refused the connection before a byte was sent.
            ledger.release(id).await.map_err(|_| UNAVAILABLE)?;
            continue;
        }
        if !matches!(target.model.as_str(), "mock-text" | "interrupted") {
            ledger.release(id).await.map_err(|_| UNAVAILABLE)?;
            return Err(UNAVAILABLE);
        }
        if !ledger.dispatch(id).await.map_err(|_| UNAVAILABLE)? {
            return Err(UNAVAILABLE);
        }
        service.calls.fetch_add(1, Ordering::SeqCst);
        let usage = TokenUsage {
            input_uncached: 1000,
            input_cached: 0,
            output: 200,
        };
        let interrupted = target.model == "interrupted";
        if stream {
            let text = if context.task_id.is_some()
                && payload["messages"][0]["content"] == "Synthetic PR changes documentation"
            {
                "Updates the documentation"
            } else {
                service.mock_reply
            };
            return Ok(stream_response(
                ledger,
                id,
                attempt,
                usage,
                interrupted,
                text,
            ));
        }
        if interrupted {
            ledger.uncertain(id).await.map_err(|_| UNAVAILABLE)?;
            return Err(UNAVAILABLE);
        }
        let event = Uuid::new_v4();
        ledger
            .settle(id, event, &usage)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if alias == "lost-ack" && crate::single::drills() {
            let replay = ledger
                .settle(id, event, &usage)
                .await
                .map_err(|_| UNAVAILABLE)?;
            if !matches!(replay, gateway_control::quota::settle::Posting::Duplicate) {
                return Err(UNAVAILABLE);
            }
        }
        return Ok(Json(json!({"id":request.to_string(),"model":alias,"object":"chat.completion",
            "choices":[{"index":0,"message":{"role":"assistant","content":service.mock_reply},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1000,"completion_tokens":200,"total_tokens":1200}})).into_response());
    }
    Err(UNAVAILABLE)
}

fn stream_response(
    ledger: Ledger,
    id: Uuid,
    attempt: Uuid,
    usage: TokenUsage,
    interrupted: bool,
    text: &'static str,
) -> Response {
    let (output, client) = mpsc::channel(1);
    tokio::spawn(async move {
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            if tx
                .send(
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[{"delta":{"content":text}}]})
                    )
                    .into_bytes(),
                )
                .await
                .is_err()
            {
                return;
            }
            if !interrupted {
                if crate::single::drills()
                    || std::env::var("CELESTIA_BENCHMARK").as_deref() == Ok("1")
                {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                let _=tx.send(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":200}}\n\ndata: [DONE]\n\n".to_vec()).await;
            }
        });
        let result = relay(attempt.to_string(), || rx, output).await;
        // A failed write leaves a dispatched record for the recovery scanner.
        if result.pending_reconciliation() {
            let _ = ledger.uncertain(id).await;
        } else {
            let _ = ledger.settle(id, Uuid::new_v4(), &usage).await;
        }
    });
    let stream = ReceiverStream::new(client).map(|event| {
        let data = match event {
            Event::Chunk(value) => value.to_string(),
            Event::Done => "[DONE]".into(),
        };
        Ok::<_, std::convert::Infallible>(format!("data: {data}\n\n"))
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}
