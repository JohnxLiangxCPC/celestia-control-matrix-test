//! A reservation follows a single physical exchange, including after the HTTP handler returns.
use super::{Endpoint, Error, Result, history::Stored, telemetry::Trace};
use axum::body::BodyDataStream;
use axum::{
    Json,
    body::{Body, to_bytes},
    response::{IntoResponse, Response},
};
use gateway_control::quota::{Ledger, settle::Posting};
use gateway_llm::providers::responses::Translation;
use gateway_llm::sse::{Decoder, Event};
use gateway_runtime::ports::TokenUsage;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::mpsc,
    time::{Instant, timeout_at},
};
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use uuid::Uuid;

pub(super) const RESPONSE_LIMIT: usize = 4 * 1024 * 1024;

pub(crate) struct Call {
    pub hosted: Option<super::hosted::Tool>,
    pub remote: Option<super::remote::Remote>,
    pub context: gateway_runtime::ports::ExecutionContext,
    pub endpoint: Arc<Endpoint>,
    pub permit: super::health::Permit,
    pub trace: Option<Trace>,
    pub ledger: Ledger,
    pub id: Uuid,
    pub payload: Value,
    pub responses: bool,
    pub output: u32,
}

enum Phase {
    Held,
    Dispatched,
    Posted,
    Deferred,
}
struct Receipt {
    ledger: Ledger,
    id: Uuid,
    phase: Phase,
    trace: Option<Trace>,
}
impl Drop for Receipt {
    fn drop(&mut self) {
        if matches!(self.phase, Phase::Posted | Phase::Deferred) {
            return;
        }
        let (ledger, id, held) = (
            self.ledger.clone(),
            self.id,
            matches!(self.phase, Phase::Held),
        );
        // A process crash before this write is covered by the database recovery scanner.
        tokio::spawn(async move {
            if held {
                let _ = ledger.release(id).await;
            } else {
                let _ = ledger.uncertain(id).await;
            }
        });
    }
}
impl Receipt {
    async fn post(&mut self, usage: TokenUsage, kind: Option<&str>) -> Result<()> {
        if let Some(t) = &mut self.trace {
            t.first_output();
            t.mark("model.receiving");
        }
        let result = self
            .ledger
            .settle_tool(self.id, Uuid::new_v4(), &usage, kind)
            .await
            .map_err(|_| Error::Store)?;
        if !matches!(result, Posting::Posted(_)) {
            return Err(Error::Store);
        }
        self.phase = Phase::Posted;
        if let Some(t) = &mut self.trace {
            t.finish();
        }
        Ok(())
    }
}

fn tokens(u: &Value) -> Result<TokenUsage> {
    let total = u["prompt_tokens"].as_u64().ok_or(Error::BadReply)?;
    let output = u["completion_tokens"].as_u64().ok_or(Error::BadReply)?;
    let cached = u["prompt_tokens_details"]
        .get("cached_tokens")
        .map(|v| v.as_u64().ok_or(Error::BadReply))
        .transpose()?
        .unwrap_or(0);
    if let Some(n) = u.get("total_tokens")
        && n.as_u64() != Some(total.checked_add(output).ok_or(Error::BadReply)?)
    {
        return Err(Error::BadReply);
    }
    Ok(TokenUsage {
        input_uncached: total.checked_sub(cached).ok_or(Error::BadReply)?,
        input_cached: cached,
        output,
    })
}

impl Call {
    pub async fn run(self) -> Result<Response> {
        let mut receipt = Receipt {
            ledger: self.ledger,
            id: self.id,
            phase: Phase::Held,
            trace: self.trace,
        };
        let mut data = self.payload;
        let alias = data["model"].clone();
        if self.hosted.is_some() {
            data["max_tool_calls"] = json!(1);
            data["parallel_tool_calls"] = json!(false);
        }
        let stream = data["stream"] == true;
        let background = self.responses && data["background"] == true;
        let store = self.responses && data["store"] == true;
        let endpoint = self.endpoint;
        data["model"] = json!(endpoint.config.model);
        let mut translation = endpoint.format.map(|f| {
            Translation::new(
                f,
                self.id.simple().to_string(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            )
        });
        let path = if let Some(format) = endpoint.format {
            let (path, request) = format
                .request(&data, &endpoint.config.model, self.output)
                .map_err(|_| Error::Invalid)?;
            data = request;
            path
        } else if self.responses {
            data["max_output_tokens"] = json!(self.output);
            "/v1/responses".into()
        } else {
            data["max_completion_tokens"] = json!(self.output);
            if stream {
                data["stream_options"] = json!({"include_usage":true});
            }
            "/v1/chat/completions".into()
        };
        let deadline = Instant::now() + endpoint.timeout();
        let mut socket = timeout_at(deadline, endpoint.open())
            .await
            .unwrap_or(Err(Error::TimedOut))
            .inspect_err(|_| self.permit.offline())?;
        if let Some(remote) = &self.remote {
            remote.consume(&receipt.ledger).await?;
        }
        if !receipt
            .ledger
            .dispatch(receipt.id)
            .await
            .map_err(|_| Error::Store)?
        {
            return Err(Error::Store);
        }
        receipt.phase = Phase::Dispatched;
        let incoming = timeout_at(
            deadline,
            endpoint.send(&mut socket, &path, data, &self.permit),
        )
        .await
        .map_err(|_| {
            self.permit.offline();
            Error::TimedOut
        })??;
        if !stream {
            let bytes = timeout_at(deadline, to_bytes(Body::new(incoming), RESPONSE_LIMIT))
                .await
                .map_err(|_| Error::TimedOut)?
                .map_err(|_| Error::BadReply)?;
            let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::BadReply)?;
            if let Some(adapter) = &mut translation {
                value = adapter.full(&value).map_err(|_| Error::BadReply)?;
            }
            if background {
                let reply = super::background::create(
                    &receipt.ledger,
                    receipt.id,
                    &self.context.principal_id,
                    alias.as_str().ok_or(Error::Invalid)?,
                    &endpoint,
                    value,
                )
                .await?;
                receipt.phase = Phase::Deferred;
                if let Some(t) = &mut receipt.trace {
                    t.deferred();
                }
                endpoint.recycle(socket);
                return Ok(reply);
            }
            let mut reference = None;
            let mut billed = None;
            let usage = if let Some(tool) = &self.hosted {
                let (usage, used) = tool.receipt(&value)?;
                if used {
                    billed = Some(tool.kind.as_str());
                }
                usage
            } else if let Some(remote) = self.remote {
                let (usage, stored) = remote.receipt(&endpoint, &value)?;
                reference = Some(stored);
                usage
            } else if self.responses {
                gateway_llm::responses::completion(&value).map_err(|_| Error::BadReply)?
            } else {
                if value["object"] != "chat.completion"
                    || !value["choices"].is_array()
                    || !value["error"].is_null()
                {
                    return Err(Error::BadReply);
                }
                tokens(&value["usage"])?
            };
            value["model"] = alias.clone();
            receipt.post(usage, billed).await?;
            if reference.is_some() {
                // Provider tools remain approval-gated. Do not create a usable handle for flagged arguments.
                for item in value["output"].as_array().ok_or(Error::BadReply)? {
                    if item["type"] == "mcp_approval_request"
                        && let Some(rule) =
                            gateway_runtime::input::inspect(&self.context.scope, &item["arguments"])
                                .map_err(|_| Error::Store)?
                    {
                        gateway_control::identity::blocked(
                            &receipt.ledger.pool,
                            &self.context,
                            rule,
                        )
                        .await
                        .map_err(|_| Error::Store)?;
                        return Err(Error::InputBlocked);
                    }
                }
            }
            if store {
                match reference {
                    Some(stored) => stored,
                    None => Stored::parse(&value)?,
                }
                .save(
                    &receipt.ledger,
                    receipt.id,
                    &self.context.principal_id,
                    alias.as_str().ok_or(Error::Invalid)?,
                    &endpoint,
                )
                .await?;
            }
            endpoint.recycle(socket);
            return Ok(Json(value).into_response());
        }
        let (tx, rx) = mpsc::channel::<String>(2);
        tokio::spawn(async move {
            let mut input = Body::new(incoming).into_data_stream();
            let result = tokio::select! {
                _=tx.closed()=>return,
                v=timeout_at(deadline,pump(&mut input,&alias,&tx,self.responses,store,&mut receipt.trace,translation))=>v,
            };
            if let Ok(Ok((usage, terminal, stored))) = result
                && receipt.post(usage, None).await.is_ok()
            {
                if let Some(stored) = stored
                    && stored
                        .save(
                            &receipt.ledger,
                            receipt.id,
                            &self.context.principal_id,
                            alias.as_str().unwrap_or_default(),
                            &endpoint,
                        )
                        .await
                        .is_err()
                {
                    return;
                }
                if tx.send(terminal).await.is_err() {
                    return;
                }
                // Do not add a round trip to client-visible completion. Only reuse
                // clean HTTP framing, including the last chunk of a chunked SSE body.
                drop(tx);
                let drain = Instant::now() + std::time::Duration::from_millis(100);
                if matches!(
                    timeout_at(deadline.min(drain), input.next()).await,
                    Ok(None)
                ) {
                    endpoint.recycle(socket);
                }
            }
        });
        let body =
            Body::from_stream(ReceiverStream::new(rx).map(Ok::<_, std::convert::Infallible>));
        Ok((
            [
                ("content-type", "text/event-stream"),
                ("cache-control", "no-store"),
            ],
            body,
        )
            .into_response())
    }
}

async fn pump(
    input: &mut BodyDataStream,
    alias: &Value,
    tx: &mpsc::Sender<String>,
    responses: bool,
    store: bool,
    trace: &mut Option<Trace>,
    mut translation: Option<Translation>,
) -> Result<(TokenUsage, String, Option<Stored>)> {
    let mut decoder = Decoder::default();
    let mut native = gateway_llm::responses::Stream::default();
    let mut usage = None;
    let mut remaining = RESPONSE_LIMIT;
    while let Some(bytes) = input.next().await {
        let bytes = bytes.map_err(|_| Error::BadReply)?;
        remaining = remaining.checked_sub(bytes.len()).ok_or(Error::BadReply)?;
        let mut frames = Vec::new();
        decoder
            .feed(&bytes, |event| frames.push(event))
            .map_err(|_| Error::BadReply)?;
        let frames = if let Some(adapter) = &mut translation {
            let mut converted = Vec::new();
            for event in frames {
                let Event::Chunk(chunk) = event else {
                    return Err(Error::BadReply);
                };
                converted.extend(
                    adapter
                        .frame(&chunk)
                        .map_err(|_| Error::BadReply)?
                        .into_iter()
                        .map(Event::Chunk),
                )
            }
            converted
        } else {
            frames
        };
        for frame in frames {
            if responses {
                let Event::Chunk(value) = frame else {
                    return Err(Error::BadReply);
                };
                if matches!(
                    value["type"].as_str(),
                    Some("response.output_text.delta" | "response.function_call_arguments.delta")
                ) && let Some(t) = trace
                {
                    t.first_output();
                }
                let stored = if store
                    && matches!(
                        value["type"].as_str(),
                        Some("response.completed" | "response.incomplete")
                    ) {
                    Some(Stored::parse(&value["response"])?)
                } else {
                    None
                };
                let (wire, usage) = native.accept(value, alias).map_err(|_| Error::BadReply)?;
                if let Some(usage) = usage {
                    return Ok((usage, wire, stored));
                }
                tx.send(wire).await.map_err(|_| Error::BadReply)?;
                continue;
            }
            match frame {
                Event::Done => {
                    return Ok((
                        usage.ok_or(Error::BadReply)?,
                        "data: [DONE]\n\n".into(),
                        None,
                    ));
                }
                Event::Chunk(mut v) => {
                    if !v["choices"].is_array() || !v["error"].is_null() || usage.is_some() {
                        return Err(Error::BadReply);
                    }
                    if !v["usage"].is_null() {
                        usage = Some(tokens(&v["usage"])?);
                    }
                    if v["choices"][0]["delta"]["content"].is_string()
                        && let Some(t) = trace
                    {
                        t.first_output();
                    }
                    v["model"] = alias.clone();
                    tx.send(format!("data: {v}\n\n"))
                        .await
                        .map_err(|_| Error::BadReply)?;
                }
            }
        }
    }
    Err(Error::BadReply)
}
