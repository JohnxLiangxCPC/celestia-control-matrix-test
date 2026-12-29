//! Gemini counts cached content inside promptTokenCount.
use super::{DecodeError, Event, Result, inclusive_usage, optional_count, text, tool};
use serde_json::{Value, json};

pub fn request(prompt: &str, max_tokens: u32) -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":prompt}]}],"generationConfig":{"maxOutputTokens":max_tokens}})
}

pub fn decode(value: &Value) -> Result<Vec<Event>> {
    if value["error"]["code"] == 429 {
        return Ok(vec![Event::RateLimited]);
    }
    let mut events = vec![];
    if let Some(candidates) = value.get("candidates") {
        for candidate in candidates.as_array().ok_or(DecodeError::Invalid)? {
            if candidate["content"]["role"] != "model" {
                return Err(DecodeError::Unsupported);
            }
            for part in candidate["content"]["parts"]
                .as_array()
                .ok_or(DecodeError::Invalid)?
            {
                if part.get("thought").is_some() {
                    return Err(DecodeError::Unsupported);
                }
                if let Some(content) = part.get("text") {
                    events.push(Event::Text(text(content)?))
                } else if let Some(call) = part.get("functionCall") {
                    events.push(tool(&call["name"], &call["args"])?)
                } else {
                    return Err(DecodeError::Unsupported);
                }
            }
        }
    }
    if let Some(u) = value.get("usageMetadata") {
        if optional_count(u, "thoughtsTokenCount")? > 0 {
            return Err(DecodeError::Unsupported);
        }
        events.push(inclusive_usage(
            &u["promptTokenCount"],
            optional_count(u, "cachedContentTokenCount")?,
            &u["candidatesTokenCount"],
        )?);
    }
    if events.is_empty() {
        return Err(DecodeError::Unsupported);
    }
    Ok(events)
}
