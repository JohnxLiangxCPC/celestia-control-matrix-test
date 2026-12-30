//! Local synthetic completion endpoint backed by the replicated control ledger.
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, Method, StatusCode as Code},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use gateway_llm::providers::openai_compatible::{MAX_REQUEST_BYTES, validate};
use gateway_runtime::{cluster::Shared, mesh::PROJECT};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/v1/models", get(list))
        .route("/v1/chat/completions", post(chat))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}
async fn list(State(s): State<Shared>, headers: HeaderMap) -> Result<Json<Value>, Code> {
    s.authorize(&headers, "model", "review").await?;
    Ok(Json(
        json!({"object":"list","data":[{"object":"model","id":"review"}]}),
    ))
}
const FAILED: Code = Code::SERVICE_UNAVAILABLE;
async fn settle(s: &Shared, mut event: Value) -> Result<(), Code> {
    event["event_id"] = json!(Uuid::new_v4());
    event["usage"] = json!({"input_uncached":1000,"input_cached":0,"output":200});
    let response = s
        .client
        .rpc(Method::POST, "/internal/v1/usage-events", json!([event]))
        .await?;
    if !matches!(
        response[0]["status"].as_str(),
        Some("accepted" | "duplicate")
    ) {
        return Err(FAILED);
    }
    Ok(())
}
async fn chat(State(s): State<Shared>, headers: HeaderMap, body: Bytes) -> Result<Response, Code> {
    let input = match validate(&body) {
        Ok(input) => input,
        Err(err) => return Ok(err.into_response()),
    };
    let name = input["model"].as_str().ok_or(Code::BAD_REQUEST)?;
    let ctx = s.authorize_input(&headers, "model", name, &input).await?;
    if name != "review" {
        return Err(Code::NOT_FOUND);
    }
    let hold=s.client.rpc(Method::POST,"/internal/v1/reservations",json!({
 "org_id":PROJECT,"project_id":PROJECT,"request_id":ctx.request_id,"attempt_id":Uuid::new_v4(),"currency":"USD","pricing_revision":1,"estimate":"0.003600000000"})).await?;
    let id = hold["reservation_id"].as_str().ok_or(FAILED)?;
    let prefix = format!("/internal/v1/reservations/{id}");
    s.client
        .rpc(Method::POST, &format!("{prefix}/dispatch"), hold.clone())
        .await?;
    if input["stream"] == true {
        let (tx, rx) = mpsc::channel::<Result<String, std::convert::Infallible>>(1);
        tokio::spawn(async move {
            let _ = tx
                .send(Ok(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n".into(),
                ))
                .await;
            tokio::select! {
            _=tx.closed()=>{let _=s.client.rpc(Method::POST,&format!("{prefix}/pending"),hold).await;},
            _=tokio::time::sleep(std::time::Duration::from_secs(1))=>{
            if settle(&s,hold).await.is_ok(){
            let _=tx.send(Ok("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":200}}\n\ndata: [DONE]\n\n".into())).await;
            }
            }
            }
        });
        return Ok((
            [("content-type", "text/event-stream")],
            Body::from_stream(ReceiverStream::new(rx)),
        )
            .into_response());
    }
    settle(&s, hold).await?;
    Ok(Json(json!({"id":ctx.request_id,"model":name,"object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":200,"total_tokens":1200}})).into_response())
}
