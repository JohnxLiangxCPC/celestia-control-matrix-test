//! Unmetered fixed-response references. Opt in only on the local benchmark listener.
use axum::{
    Json, Router,
    body::Body,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{convert::Infallible, time::Duration};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

pub(crate) fn routes() -> Router {
    Router::new()
 .route("/v1/chat/completions",post(completion))
 .route("/mcp/github",post(|Json(input):Json<Value>|async move{Json(json!({"jsonrpc":"2.0","id":input["id"],"result":{"resultType":"complete","content":[{"type":"text","text":"Synthetic PR changes documentation"}]}}))}))
 .route("/api/v1/tasks",post(|Json(_):Json<Value>|async{(axum::http::StatusCode::ACCEPTED,Json(json!({"task_id":Uuid::new_v4(),"state":"working"})))}))
 .route("/api/v1/tasks/{id}",get(||async{Json(json!({"state":"completed"}))}))
}
async fn completion(Json(body): Json<Value>) -> Response {
    if body["stream"] != true {
        return Json(json!({"id":Uuid::new_v4(),"model":"review","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000,"completion_tokens":200,"total_tokens":1200}})).into_response();
    }
    let (tx, rx) = mpsc::channel::<Result<&str, Infallible>>(1);
    tokio::spawn(async move {
        if tx
            .send(Ok(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            ))
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _=tx.send(Ok("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":200}}\n\ndata: [DONE]\n\n")).await;
        }
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(ReceiverStream::new(rx)),
    )
        .into_response()
}
