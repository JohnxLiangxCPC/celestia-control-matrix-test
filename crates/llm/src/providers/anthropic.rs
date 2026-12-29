//! Anthropic Messages reports ordinary input separately from cache reads.
use super::{DecodeError, Event, Result, count, optional_count, text, tool};
use gateway_contracts::TokenUsage;
use serde_json::{Value, json};

pub fn request(model: &str, prompt: &str, max_tokens: u32) -> Value {
    json!({"model":model,"messages":[{"role":"user","content":prompt}],"max_tokens":max_tokens})
}

fn usage(input: &Value, output: &Value) -> Result<Event> {
    if optional_count(input, "cache_creation_input_tokens")? > 0 {
        return Err(DecodeError::Unsupported);
    }
    Ok(Event::Usage(TokenUsage {
        input_uncached: count(&input["input_tokens"])?,
        input_cached: optional_count(input, "cache_read_input_tokens")?,
        output: count(&output["output_tokens"])?,
    }))
}

pub fn decode(value: &Value) -> Result<Vec<Event>> {
    if value["error"]["type"] == "rate_limit_error" {
        return Ok(vec![Event::RateLimited]);
    }
    if value["type"] != "message" || value["role"] != "assistant" {
        return Err(DecodeError::Unsupported);
    }
    let mut out = vec![];
    for block in value["content"].as_array().ok_or(DecodeError::Invalid)? {
        out.push(match block["type"].as_str() {
            Some("text") => Event::Text(text(&block["text"])?),
            Some("tool_use") => tool(&block["name"], &block["input"])?,
            _ => return Err(DecodeError::Unsupported),
        });
    }
    if let Some(u) = value.get("usage") {
        out.push(usage(u, u)?);
    }
    Ok(out)
}

#[derive(Default)]
pub struct Stream {
    input: Option<Value>,
}

impl Stream {
    pub fn decode(&mut self, value: &Value) -> Result<Option<Event>> {
        match value["type"].as_str() {
            Some("message_start") => {
                self.input = value["message"].get("usage").cloned();
                Ok(None)
            }
            Some("content_block_delta") if value["delta"]["type"] == "text_delta" => {
                Ok(Some(Event::Text(text(&value["delta"]["text"])?)))
            }
            Some("message_delta") => match (&self.input, value.get("usage")) {
                (Some(input), Some(output)) => Ok(Some(usage(input, output)?)),
                _ => Ok(None),
            },
            Some("content_block_stop" | "message_stop" | "ping") => Ok(None),
            Some("content_block_start") if value["content_block"]["type"] == "text" => Ok(None),
            _ => Err(DecodeError::Unsupported),
        }
    }
}
