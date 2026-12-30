pub mod anthropic;
pub mod openai_compatible;
use gateway_contracts::TokenUsage;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Text(String),
    Tool { name: String, arguments: Value },
    Usage(TokenUsage),
    RateLimited,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DecodeError {
    Invalid,
    Unsupported,
}

type Result<T> = std::result::Result<T, DecodeError>;

fn text(value: &Value) -> Result<String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or(DecodeError::Invalid)
}
fn tool(name: &Value, args: &Value) -> Result<Event> {
    if !args.is_object() {
        return Err(DecodeError::Invalid);
    }
    Ok(Event::Tool {
        name: text(name)?,
        arguments: args.clone(),
    })
}
fn count(value: &Value) -> Result<u64> {
    value.as_u64().ok_or(DecodeError::Invalid)
}
fn optional_count(value: &Value, name: &str) -> Result<u64> {
    value
        .get(name)
        .map(count)
        .transpose()
        .map(|n| n.unwrap_or_default())
}

pub mod gemini;

fn inclusive_usage(total: &Value, cached: u64, output: &Value) -> Result<Event> {
    Ok(Event::Usage(TokenUsage {
        input_uncached: count(total)?
            .checked_sub(cached)
            .ok_or(DecodeError::Invalid)?,
        input_cached: cached,
        output: count(output)?,
    }))
}
pub mod responses;
