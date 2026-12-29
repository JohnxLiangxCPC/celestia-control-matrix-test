//! Validate the text-only Chat Completions subset before a provider receives any input.
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub struct Invalid {
    code: &'static str,
    parameter: Option<String>,
}

impl Invalid {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            parameter: None,
        }
    }
}

impl IntoResponse for Invalid {
    fn into_response(self) -> Response {
        let status = if self.code == "request_too_large" {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        };
        (status,Json(json!({"error":{"type":"invalid_request_error","code":self.code,"message":self.code,"param":self.parameter}}))).into_response()
    }
}

fn fields(value: &Value, allowed: &[&str]) -> Result<(), Invalid> {
    let obj = value
        .as_object()
        .ok_or_else(|| Invalid::new("invalid_object"))?;
    if let Some(field) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(Invalid {
            code: "unsupported_field",
            parameter: Some(field.clone()),
        });
    }
    Ok(())
}

pub fn validate(body: &[u8]) -> Result<Value, Invalid> {
    if body.len() > MAX_REQUEST_BYTES {
        return Err(Invalid::new("request_too_large"));
    }
    let payload: Value = serde_json::from_slice(body).map_err(|_| Invalid::new("invalid_json"))?;
    fields(&payload, &["model", "messages", "stream"])?;
    if payload["model"]
        .as_str()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(Invalid::new("invalid_model"));
    }
    if payload.get("stream").is_some_and(|v| !v.is_boolean()) {
        return Err(Invalid::new("invalid_stream"));
    }
    let messages = payload["messages"]
        .as_array()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| Invalid::new("invalid_messages"))?;
    for message in messages {
        fields(message, &["role", "content"])?;
        if !matches!(
            message["role"].as_str(),
            Some("user" | "assistant" | "system")
        ) {
            return Err(Invalid::new("unsupported_role"));
        }
        if !message["content"].is_string() {
            return Err(Invalid::new("text_required"));
        }
    }
    Ok(payload)
}
