//! Translation is intentionally restricted to one text candidate. Preserve turn order,
//! stop reasons and non-overlapping token counts or reject the exchange.
use super::{
    DecodeError::{Invalid, Unsupported},
    Event, Result, anthropic, gemini, text,
};
use gateway_contracts::TokenUsage;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Anthropic,
    Gemini,
}
impl Format {
    pub fn request(self, data: &Value, model: &str, limit: u32) -> Result<(String, Value)> {
        if data.as_object().is_none_or(|m| {
            m.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "model"
                        | "instructions"
                        | "input"
                        | "stream"
                        | "store"
                        | "max_output_tokens"
                        | "background"
                )
            })
        }) || data["store"] == true
            || data["background"] == true
        {
            return Err(Unsupported);
        }
        let mut system = data.get("instructions").map(text).transpose()?;
        let turns = if let Some(raw) = data["input"].as_str() {
            vec![json!({"role":"user","content":raw})]
        } else {
            data["input"].as_array().ok_or(Invalid)?.clone()
        };
        let mut messages = Vec::new();
        for turn in turns {
            if turn.get("id").is_some() || turn.get("status").is_some() {
                return Err(Unsupported);
            }
            let body = &turn["content"];
            let content = if let Some(parts) = body.as_array() {
                if parts.len() != 1 {
                    return Err(Unsupported);
                }
                text(&parts[0]["text"])?
            } else {
                text(body)?
            };
            let role = turn["role"].as_str().ok_or(Unsupported)?;
            if role == "system" && system.is_none() && messages.is_empty() {
                system = Some(content);
                continue;
            }
            if role
                != if messages.len().is_multiple_of(2) {
                    "user"
                } else {
                    "assistant"
                }
            {
                return Err(Unsupported);
            }
            messages.push(match self{
                Self::Anthropic=>json!({"role":role,"content":content}),
                Self::Gemini=>json!({"role":if role=="assistant"{"model"}else{role},"parts":[{"text":content}]}),
            });
        }
        if messages.len().is_multiple_of(2) {
            return Err(Unsupported);
        }
        let stream = data["stream"] == true;
        let (path, mut payload, field) = match self {
            Self::Anthropic => (
                "/v1/messages".to_owned(),
                json!({"model":model,"messages":messages,"max_tokens":limit,"stream":stream}),
                "system",
            ),
            Self::Gemini => {
                if model.is_empty()
                    || !model
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                {
                    return Err(Unsupported);
                }
                let action = if stream {
                    "streamGenerateContent?alt=sse"
                } else {
                    "generateContent"
                };
                (
                    format!("/v1beta/models/{model}:{action}"),
                    json!({"contents":messages,"generationConfig":{"maxOutputTokens":limit,"candidateCount":1}}),
                    "systemInstruction",
                )
            }
        };
        if let Some(system) = system {
            payload[field] = if self == Self::Gemini {
                json!({"parts":[{"text":system}]})
            } else {
                json!(system)
            }
        }
        Ok((path, payload))
    }
}

fn stop(reason: &Value, format: Format) -> Result<bool> {
    match (format, reason.as_str()) {
        (Format::Anthropic, Some("end_turn")) | (Format::Gemini, Some("STOP")) => Ok(false),
        (Format::Anthropic, Some("max_tokens")) | (Format::Gemini, Some("MAX_TOKENS")) => Ok(true),
        _ => Err(Unsupported),
    }
}

fn candidate(value: &Value) -> Result<&Value> {
    let candidate = &value["candidates"]
        .as_array()
        .filter(|v| v.len() == 1)
        .ok_or(Unsupported)?[0];
    if candidate.get("groundingMetadata").is_some()
        || candidate.get("citationMetadata").is_some()
        || candidate["content"]["parts"]
            .as_array()
            .is_none_or(|parts| {
                parts.iter().any(|p| {
                    p.as_object()
                        .is_none_or(|o| o.len() != 1 || !p["text"].is_string())
                })
            })
    {
        return Err(Unsupported);
    }
    Ok(candidate)
}

pub struct Translation {
    format: Format,
    id: String,
    created: u64,
    text: String,
    sequence: u64,
    decoder: anthropic::Stream,
    started: bool,
    block: bool,
    limited: Option<bool>,
    usage: Option<TokenUsage>,
}
impl Translation {
    pub fn new(format: Format, id: String, created: u64) -> Self {
        Self {
            format,
            id,
            created,
            text: String::new(),
            sequence: 0,
            decoder: Default::default(),
            started: false,
            block: false,
            limited: None,
            usage: None,
        }
    }
    fn response(&self, done: bool) -> Result<Value> {
        let mut result = json!({"id":format!("resp_{}",self.id),"object":"response","created_at":self.created,
            "status":"in_progress","error":null,"incomplete_details":null,"output":[],"usage":null,"store":false});
        if done {
            let u = self.usage.as_ref().ok_or(Invalid)?;
            let input = u
                .input_uncached
                .checked_add(u.input_cached)
                .ok_or(Invalid)?;
            let total = input.checked_add(u.output).ok_or(Invalid)?;
            let status = if self.limited.ok_or(Invalid)? {
                result["incomplete_details"] = json!({"reason":"max_output_tokens"});
                "incomplete"
            } else {
                "completed"
            };
            result["status"] = json!(status);
            result["output"] = json!([{"id":format!("msg_{}",self.id),"type":"message","status":status,"role":"assistant",
                "content":[{"type":"output_text","text":self.text,"annotations":[]}]}]);
            result["usage"] = json!({"input_tokens":input,"input_tokens_details":{"cached_tokens":u.input_cached},
                "output_tokens":u.output,"output_tokens_details":{"reasoning_tokens":0},"total_tokens":total});
        }
        Ok(result)
    }

    fn consume(&mut self, events: Vec<Event>) -> Result<String> {
        let mut delta = String::new();
        for event in events {
            match event {
                Event::Text(t) => delta.push_str(&t),
                Event::Usage(u) => self.usage = Some(u),
                _ => return Err(Unsupported),
            }
        }
        self.text.push_str(&delta);
        Ok(delta)
    }
    pub fn full(&mut self, value: &Value) -> Result<Value> {
        let events = match self.format {
            Format::Gemini => {
                self.limited = Some(stop(&candidate(value)?["finishReason"], self.format)?);
                gemini::decode(value)?
            }
            Format::Anthropic => {
                self.limited = Some(stop(&value["stop_reason"], self.format)?);
                if value["content"]
                    .as_array()
                    .is_none_or(|v| v.len() != 1 || !v[0]["citations"].is_null())
                {
                    return Err(Unsupported);
                }
                anthropic::decode(value)?
            }
        };
        self.consume(events)?;
        self.response(true)
    }
    fn anthropic_frame(&mut self, v: &Value) -> Result<(Vec<Event>, bool)> {
        let mut done = false;
        match v["type"].as_str() {
            Some("ping") => return Ok((vec![], false)),
            Some("message_start") if !self.started && v["message"]["role"] == "assistant" => {
                self.started = true
            }
            Some("content_block_start")
                if self.started
                    && !self.block
                    && self.limited.is_none()
                    && v["index"] == 0
                    && v["content_block"]["text"] == "" =>
            {
                self.block = true
            }
            Some("content_block_delta") if self.block && v["index"] == 0 => (),
            Some("content_block_stop") if self.block && v["index"] == 0 => self.block = false,
            Some("message_delta") if self.started && !self.block && self.limited.is_none() => {
                self.limited = Some(stop(&v["delta"]["stop_reason"], self.format)?);
            }
            Some("message_stop") if self.limited.is_some() => done = true,
            _ => return Err(Unsupported),
        }
        Ok((self.decoder.decode(v)?.into_iter().collect(), done))
    }
    pub fn frame(&mut self, v: &Value) -> Result<Vec<Value>> {
        let (events, done) = match self.format {
            Format::Anthropic => self.anthropic_frame(v)?,
            Format::Gemini => {
                let c = candidate(v)?;
                let done = c.get("finishReason").is_some();
                if done {
                    self.limited = Some(stop(&c["finishReason"], self.format)?);
                    if !v["usageMetadata"].is_object() {
                        return Err(Invalid);
                    }
                }
                let mut raw = v.clone();
                if !done {
                    raw.as_object_mut().ok_or(Invalid)?.remove("usageMetadata");
                }
                (gemini::decode(&raw)?, done)
            }
        };
        let delta = self.consume(events)?;
        let mut out = Vec::new();
        let id = format!("msg_{}", self.id);
        if self.sequence == 0 {
            out.push(json!({"type":"response.created","response":self.response(false)?}));
            out.push(json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","role":"assistant","id":id,"status":"in_progress","content":[]}}));
            out.push(json!({"type":"response.content_part.added","output_index":0,"item_id":id,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}));
        }
        if !delta.is_empty() {
            out.push(json!({"type":"response.output_text.delta","item_id":id,"output_index":0,"content_index":0,"delta":delta,"logprobs":[]}));
        }
        if done {
            let response = self.response(true)?;
            let item = &response["output"][0];
            out.push(json!({"type":"response.output_text.done","item_id":id,"output_index":0,"content_index":0,"text":self.text,"logprobs":[]}));
            out.push(json!({"type":"response.content_part.done","item_id":id,"output_index":0,"content_index":0,"part":item["content"][0]}));
            out.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
            out.push(json!({"type":if self.limited==Some(true){"response.incomplete"}else{"response.completed"},"response":response}));
        }
        for event in &mut out {
            event["sequence_number"] = json!(self.sequence);
            self.sequence += 1;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_drop_state_or_tools() {
        for format in [Format::Anthropic, Format::Gemini] {
            for extra in [
                json!({"store":true}),
                json!({"tools":[]}),
                json!({"previous_response_id":"resp_x"}),
                json!({"reasoning":{}}),
            ] {
                let mut v = extra;
                v["input"] = json!("ask");
                assert!(format.request(&v, "demo", 30).is_err());
            }
        }
    }
    #[test]
    fn limits_are_incomplete_and_unpriced_tokens_are_rejected() {
        let mut value = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"partial"}]},"finishReason":"MAX_TOKENS"}],
            "usageMetadata":{"promptTokenCount":13,"cachedContentTokenCount":3,"candidatesTokenCount":4}});
        let convert = |v: &Value| Translation::new(Format::Gemini, "test".into(), 0).full(v);
        let result = convert(&value).unwrap();
        assert_eq!(result["status"], "incomplete");
        assert_eq!(result["usage"]["total_tokens"], 17);
        value["usageMetadata"]["thoughtsTokenCount"] = json!(1);
        assert!(convert(&value).is_err());
        let v = json!({"type":"message","role":"assistant","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn",
            "usage":{"input_tokens":2,"output_tokens":1,"cache_creation_input_tokens":1}});
        assert!(
            Translation::new(Format::Anthropic, "test".into(), 0)
                .full(&v)
                .is_err()
        );
    }
}
