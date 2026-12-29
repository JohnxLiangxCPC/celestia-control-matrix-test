//! In-process test route. No production binary mounts the mock.
use crate::providers::openai_compatible::{MAX_REQUEST_BYTES, validate};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State, rejection::BytesRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

type Counter = Arc<AtomicUsize>;

async fn chat(State(calls): State<Counter>, body: Result<Bytes, BytesRejection>) -> Response {
    let body=match body {
        Ok(b)=>b,
        Err(_)=>return (StatusCode::PAYLOAD_TOO_LARGE,Json(json!({"error":{"code":"request_too_large","type":"invalid_request_error","message":"body exceeds limit"}}))).into_response()
    };
    let request = match validate(&body) {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let replay: Value =
        serde_json::from_str(include_str!("../../../spec/fixtures/llm/replay.json")).unwrap();
    calls.fetch_add(1, Ordering::SeqCst);
    match request["model"].as_str().unwrap() {
        "busy" => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":replay["rate_limit"]["error"]})),
        )
            .into_response(),
        _ => Json(replay["text"].clone()).into_response(),
    }
}

#[tokio::test]
async fn text_only_route_rejects_invalid_inputs_before_dispatch() {
    let calls = Counter::default();
    let app = Router::new()
        .route("/test/v1/chat/completions", post(chat))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .with_state(calls.clone());
    let send = |payload: Value| {
        let router = app.clone();
        async move {
            let request = axum::http::Request::post("/test/v1/chat/completions")
                .body(axum::body::Body::from(payload.to_string()))
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("private-marker"));
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        }
    };
    let valid = json!({"model":"review","messages":[{"role":"system","content":"private-marker"},{"role":"user","content":"help"},{"role":"assistant","content":"ok"}]});
    for (key, value, code) in [
        ("role", json!("tool"), "unsupported_role"),
        ("content", json!([]), "text_required"),
        ("audio", json!({}), "unsupported_field"),
    ] {
        let mut p = valid.clone();
        p["messages"][0][key] = value;
        let (status, body) = send(p).await;
        assert_eq!(status, 400);
        assert_eq!(body["error"]["code"], code);
    }
    let mut p = valid.clone();
    p["tools"] = json!([]);
    assert_eq!(send(p).await.1["error"]["param"], "tools");
    let mut p = valid.clone();
    p["messages"][0]["content"] = json!("a".repeat(MAX_REQUEST_BYTES));
    assert_eq!(send(p).await.0, 413);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let (status, body) = send(valid.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(
        body["choices"][0]["message"],
        json!({"role":"assistant","content":"hello"})
    );
    let mut busy = valid;
    busy["model"] = json!("busy");
    let (status, body) = send(busy).await;
    assert_eq!(status, 429);
    assert_eq!(body["error"]["code"], "rate_limit");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
