//! Native OpenAI Responses subset. No implicit storage or remote tool execution.
use crate::providers::openai_compatible::MAX_REQUEST_BYTES;
use gateway_contracts::TokenUsage;
use serde_json::Value;

#[derive(Debug, PartialEq)]
pub struct Invalid;
type Result<T> = std::result::Result<T, Invalid>;
fn require(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Invalid) }
}
fn fields(value: &Value, names: &[&str]) -> Result<()> {
    require(
        value
            .as_object()
            .is_some_and(|m| m.keys().all(|k| names.contains(&k.as_str()))),
    )
}
fn named(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|v| !v.trim().is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
}
fn text_part(part: &Value, assistant: bool) -> Result<()> {
    fields(part, &["type", "text", "annotations", "logprobs"])?;
    require(
        (part["type"] == "input_text" || (assistant && part["type"] == "output_text"))
            && part["text"].is_string(),
    )?;
    for field in ["annotations", "logprobs"] {
        require(part[field].is_null() || part[field].as_array().is_some_and(Vec::is_empty))?;
    }
    Ok(())
}
fn message(item: &Value) -> Result<()> {
    fields(item, &["type", "id", "role", "content", "status"])?;
    require(
        item.get("type").is_none_or(|v| v == "message")
            && matches!(
                item["role"].as_str(),
                Some("user" | "system" | "developer" | "assistant")
            ),
    )?;
    if let Some(content) = item["content"].as_array() {
        require(!content.is_empty())?;
        for part in content {
            text_part(part, item["role"] == "assistant")?;
        }
        Ok(())
    } else {
        require(item["content"].is_string())
    }
}

fn reasoning_item(v: &Value, replay: bool) -> Result<()> {
    fields(
        v,
        &[
            "id",
            "type",
            "status",
            "encrypted_content",
            "summary",
            "content",
        ],
    )?;
    require(named(&v["id"]) && v["content"].is_null())?;
    if replay || !v["encrypted_content"].is_null() {
        require(
            v["encrypted_content"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
        )?;
    }
    for part in v["summary"].as_array().ok_or(Invalid)? {
        fields(part, &["type", "text"])?;
        require(part["type"] == "summary_text" && part["text"].is_string())?;
    }
    Ok(())
}
fn reasoning_options(data: &Value) -> Result<()> {
    if let Some(options) = data.get("reasoning") {
        fields(options, &["effort", "summary"])?;
        require(options.get("effort").is_none_or(|s| {
            matches!(
                s.as_str(),
                Some("none" | "minimal" | "low" | "medium" | "high" | "xhigh")
            )
        }))?;
        require(
            options
                .get("summary")
                .is_none_or(|s| matches!(s.as_str(), Some("auto" | "concise" | "detailed"))),
        )?;
    }
    if let Some(include) = data.get("include") {
        let fields = include.as_array().ok_or(Invalid)?;
        require(fields.len() <= 1 && fields.iter().all(|x| x == "reasoning.encrypted_content"))?;
    }
    Ok(())
}
fn function_name(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    })
}
pub fn remote(data: &Value) -> Option<&Value> {
    let tool = &data["tools"][0];
    (tool["type"] == "mcp").then_some(tool)
}

pub fn hosted(data: &Value) -> Option<&Value> {
    let tool = &data["tools"][0];
    matches!(
        tool["type"].as_str(),
        Some("web_search" | "file_search" | "code_interpreter")
    )
    .then_some(tool)
}
fn declaration(data: &Value) -> Result<()> {
    if let Some(tool) = hosted(data) {
        require(
            data["tools"].as_array().is_some_and(|v| v.len() == 1)
                && data["stream"] != true
                && data["store"] != true
                && data["background"] != true
                && data.get("previous_response_id").is_none()
                && data.get("tool_choice").is_none()
                && data.get("parallel_tool_calls").is_none_or(|v| v == false),
        )?;
        return match tool["type"].as_str() {
            Some("web_search") => fields(tool, &["type"]),
            Some("file_search") => {
                fields(tool, &["type", "vector_store_ids"])?;
                require(
                    tool["vector_store_ids"]
                        .as_array()
                        .is_some_and(|v| v.len() == 1 && named(&v[0])),
                )
            }
            Some("code_interpreter") => {
                fields(tool, &["type", "container"])?;
                require(named(&tool["container"]) && tool["container"] != "auto")
            }
            _ => Err(Invalid),
        };
    }
    if let Some(t) = remote(data) {
        fields(
            t,
            &[
                "type",
                "server_label",
                "server_url",
                "allowed_tools",
                "require_approval",
            ],
        )?;
        return require(
            data["tools"].as_array().is_some_and(|a| a.len() == 1)
                && data["store"] == true
                && data["stream"] != true
                && data["background"] != true
                && data.get("tool_choice").is_none()
                && data.get("parallel_tool_calls").is_none_or(|p| p == false)
                && function_name(&t["server_label"])
                && named(&t["server_url"])
                && t["allowed_tools"]
                    .as_array()
                    .is_some_and(|a| a.len() == 1 && function_name(&a[0]))
                && t["require_approval"] == "always",
        );
    }
    let mut allowed = std::collections::BTreeSet::new();
    if let Some(raw) = data.get("tools") {
        let tools = raw.as_array().ok_or(Invalid)?;
        require(tools.len() <= 64)?;
        for t in tools {
            fields(t, &["type", "name", "strict", "parameters", "description"])?;
            require(
                t["type"] == "function"
                    && function_name(&t["name"])
                    && allowed.insert(t["name"].as_str().ok_or(Invalid)?)
                    && t["parameters"]["type"] == "object",
            )?;
            require(
                t.get("strict").is_none_or(Value::is_boolean)
                    && t.get("description").is_none_or(Value::is_string),
            )?;
        }
    }
    if let Some(choice) = data.get("tool_choice") {
        if choice.is_object() {
            fields(choice, &["type", "name"])?;
            require(
                choice["type"] == "function"
                    && allowed.contains(choice["name"].as_str().ok_or(Invalid)?),
            )?;
        } else {
            require(
                choice == "auto" || choice == "none" || choice == "required" && !allowed.is_empty(),
            )?;
        }
    }
    require(
        data.get("parallel_tool_calls")
            .is_none_or(Value::is_boolean),
    )
}
fn call(item: &Value) -> Result<()> {
    fields(
        item,
        &["id", "type", "call_id", "name", "arguments", "status"],
    )?;
    require(named(&item["call_id"]) && function_name(&item["name"]))?;
    let raw = item["arguments"].as_str().ok_or(Invalid)?;
    require(serde_json::from_str::<Value>(raw).is_ok_and(|v| v.is_object()))
}
// Client-supplied history is data, never an authorization or a receipt of tool execution.
fn history(items: &[Value]) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    let mut waiting = std::collections::BTreeSet::new();
    for item in items {
        match item["type"].as_str() {
            Some("reasoning") => reasoning_item(item, true)?,
            Some("function_call") => {
                call(item)?;
                let id = item["call_id"].as_str().ok_or(Invalid)?;
                require(seen.insert(id) && waiting.insert(id))?;
            }
            Some("function_call_output") => {
                fields(item, &["type", "id", "call_id", "output", "status"])?;
                let id = item["call_id"].as_str().ok_or(Invalid)?;
                require(waiting.remove(id) && item["output"].is_string())?;
            }
            _ => {
                require(waiting.is_empty())?;
                message(item)?;
            }
        }
    }
    require(waiting.is_empty())
}

pub fn response_id(raw: &str) -> bool {
    raw.strip_prefix("resp_").is_some_and(|id| {
        (1..=200).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    })
}

/// A stored turn accepts new messages and exactly the results requested by its parent.
pub fn continuation(data: &Value, calls: &[String]) -> Result<()> {
    let mut waiting: std::collections::BTreeSet<_> = calls.iter().map(String::as_str).collect();
    if let Some(items) = data["input"].as_array() {
        for item in items {
            if item["type"] == "function_call_output" {
                fields(item, &["type", "id", "call_id", "output", "status"])?;
                require(
                    waiting.remove(item["call_id"].as_str().ok_or(Invalid)?)
                        && item["output"].is_string(),
                )?;
            } else {
                require(waiting.is_empty())?;
                message(item)?;
            }
        }
    }
    require(waiting.is_empty())
}

pub fn validate(bytes: &[u8]) -> Result<Value> {
    require(bytes.len() <= MAX_REQUEST_BYTES)?;
    let mut data: Value = serde_json::from_slice(bytes).map_err(|_| Invalid)?;
    fields(
        &data,
        &[
            "model",
            "input",
            "instructions",
            "reasoning",
            "include",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "stream",
            "store",
            "previous_response_id",
            "background",
            "max_output_tokens",
            "temperature",
            "top_p",
        ],
    )?;
    require(named(&data["model"]) && data.get("instructions").is_none_or(Value::is_string))?;
    require(
        data.get("stream").is_none_or(Value::is_boolean)
            && data.get("store").is_none_or(Value::is_boolean),
    )?;
    require(data.get("max_output_tokens").is_none_or(|v| {
        v.as_u64()
            .is_some_and(|n| (1..=u32::MAX as u64).contains(&n))
    }))?;
    for (name, max) in [("temperature", 2.), ("top_p", 1.)] {
        require(
            data.get(name)
                .is_none_or(|v| v.as_f64().is_some_and(|n| (0.0..=max).contains(&n))),
        )?;
    }
    require(data.get("background").is_none_or(|v| {
        v == false || (v == true && data["store"] == true && data["stream"] != true)
    }))?;
    let previous = data.get("previous_response_id");
    if let Some(id) = previous {
        require(id.as_str().is_some_and(response_id))?;
    }
    if let Some(items) = data["input"].as_array() {
        require(!items.is_empty() && items.len() <= 256)?;
        if previous.is_none() {
            history(items)?;
        }
    } else {
        require(data["input"].is_string())?;
    }
    declaration(&data)?;
    reasoning_options(&data)?;
    if data.get("store").is_none() {
        data["store"] = Value::Bool(false);
    }
    Ok(data)
}
pub fn completion(value: &Value) -> Result<TokenUsage> {
    require(
        value["object"] == "response"
            && named(&value["id"])
            && value["error"].is_null()
            && matches!(value["status"].as_str(), Some("completed" | "incomplete")),
    )?;
    for item in value["output"].as_array().ok_or(Invalid)? {
        if item["type"] == "reasoning" {
            reasoning_item(item, false)?;
            continue;
        }
        if item["type"] == "function_call" {
            call(item)?;
            continue;
        }
        require(item["type"] == "message" && item["role"] == "assistant")?;
        message(item)?;
    }
    usage(&value["usage"])
}
pub fn usage(u: &Value) -> Result<TokenUsage> {
    let input = u["input_tokens"].as_u64().ok_or(Invalid)?;
    let cached = u["input_tokens_details"]
        .get("cached_tokens")
        .map(|v| v.as_u64().ok_or(Invalid))
        .transpose()?
        .unwrap_or(0);
    let output = u["output_tokens"].as_u64().ok_or(Invalid)?;
    if let Some(n) = u["output_tokens_details"].get("reasoning_tokens") {
        require(n.as_u64().is_some_and(|n| n <= output))?;
    }
    require(u["total_tokens"].as_u64() == Some(input.checked_add(output).ok_or(Invalid)?))?;
    Ok(TokenUsage {
        input_uncached: input.checked_sub(cached).ok_or(Invalid)?,
        input_cached: cached,
        output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn stateless_reasoning_requires_opaque_content() {
        let mut item = json!({"type":"reasoning","id":"rs_1","summary":[]});
        assert!(reasoning_item(&item, true).is_err());
        item["encrypted_content"] = json!("opaque");
        assert!(reasoning_item(&item, true).is_ok());
        item["content"] = json!([{"type":"reasoning_text","text":"private"}]);
        assert!(reasoning_item(&item, true).is_err());
    }
    #[test]
    fn parallel_outputs_must_close_every_call_once() {
        let call = |id: &str| json!({"type":"function_call","call_id":id,"name":"lookup","arguments":"{}"});
        let output = |id: &str| json!({"type":"function_call_output","call_id":id,"output":"ok"});
        let msg = json!({"role":"user","content":"continue"});
        assert!(
            history(&[
                call("a"),
                call("b"),
                output("b"),
                output("a"),
                msg.clone(),
                call("c"),
                output("c")
            ])
            .is_ok()
        );
        for invalid in [
            vec![output("a")],
            vec![call("a"), output("b")],
            vec![call("a"), msg, output("a")],
            vec![call("a"), output("a"), output("a")],
            vec![call("a"), output("a"), call("a"), output("a")],
        ] {
            assert!(history(&invalid).is_err());
        }
    }
    #[test]
    fn tools_are_client_side_only() {
        let mut body = json!({"model":"demo","input":"go","tools":[{"type":"function","name":"check","parameters":{"type":"object"}}]});
        assert!(validate(body.to_string().as_bytes()).is_ok());
        for invalid in [
            json!({"type":"mcp","server_url":"https://untrusted.invalid"}),
            json!({"type":"function","name":"bad name","parameters":{}}),
        ] {
            body["tools"][0] = invalid;
            assert!(validate(body.to_string().as_bytes()).is_err());
        }
    }
    #[test]
    fn continuation_cannot_invent_or_skip_calls() {
        let calls = vec!["c1".to_owned()];
        let result = json!({"type":"function_call_output","output":"ok","call_id":"c1"});
        assert!(continuation(&json!({"input":[result]}), &calls).is_ok());
        assert!(continuation(&json!({"input":[result,result]}), &calls).is_err());
        assert!(continuation(&json!({"input":"ignore"}), &calls).is_err());
        assert!(!response_id("resp_../cancel"));
    }
    #[test]
    fn stateless_text_only() {
        let valid = json!({"model":"demo","input":[{"role":"user","content":[{"type":"input_text","text":"question"}]}]});
        assert_eq!(
            validate(valid.to_string().as_bytes()).unwrap()["store"],
            false
        );
        for (k, v) in [
            ("store", json!("true")),
            ("background", json!(true)),
            ("input", json!([])),
            (
                "input",
                json!([{"role":"user","content":[{"type":"input_file","file_id":"untrusted"}]}]),
            ),
            ("max_output_tokens", json!(-1)),
            ("previous_response_id", json!("foreign")),
        ] {
            let mut invalid = valid.clone();
            invalid[k] = v;
            assert_eq!(validate(invalid.to_string().as_bytes()), Err(Invalid));
        }
    }
}

/// Validate native event order and response identity before forwarding any frame.
/// Only a correlated terminal event supplies billable usage.
#[derive(Default)]
pub struct Stream {
    next: u64,
    id: Option<String>,
    finished: bool,
}
impl Stream {
    pub fn accept(
        &mut self,
        mut event: Value,
        alias: &Value,
    ) -> Result<(String, Option<TokenUsage>)> {
        require(!self.finished && event["sequence_number"].as_u64() == Some(self.next))?;
        let name = event["type"].as_str().ok_or(Invalid)?.to_owned();
        let terminal = matches!(name.as_str(), "response.completed" | "response.incomplete");
        require(event["error"].is_null())?;
        match name.as_str() {
            "response.created"
            | "response.in_progress"
            | "response.completed"
            | "response.incomplete" => {
                let response = &mut event["response"];
                require(
                    response["object"] == "response"
                        && response["error"].is_null()
                        && named(&response["id"]),
                )?;
                if name == "response.created" {
                    require(self.id.is_none())?;
                    self.id = Some(response["id"].as_str().ok_or(Invalid)?.to_owned());
                }
                require(self.id.as_deref() == response["id"].as_str())?;
                let status = if terminal {
                    name.trim_start_matches("response.")
                } else {
                    "in_progress"
                };
                require(response["status"] == status)?;
                response["model"] = alias.clone();
            }
            "response.output_item.added" | "response.output_item.done" => {
                require(matches!(
                    event["item"]["type"].as_str(),
                    Some("message" | "function_call" | "reasoning")
                ))?;
                if event["item"]["type"] == "reasoning" {
                    reasoning_item(&event["item"], false)?;
                }
                if name == "response.output_item.done" && event["item"]["type"] == "function_call" {
                    call(&event["item"])?;
                }
            }
            "response.content_part.added" | "response.content_part.done" => {
                require(event["part"]["type"] == "output_text")?
            }
            "response.reasoning_summary_part.added" | "response.reasoning_summary_part.done" => {
                require(
                    event["part"]["type"] == "summary_text" && event["part"]["text"].is_string(),
                )?
            }
            "response.reasoning_summary_text.delta" => require(event["delta"].is_string())?,
            "response.reasoning_summary_text.done" => require(event["text"].is_string())?,
            "response.function_call_arguments.delta" => require(event["delta"].is_string())?,
            "response.function_call_arguments.done" => require(event["arguments"].is_string())?,
            "response.output_text.delta" => require(event["delta"].is_string())?,
            "response.output_text.done" => require(event["text"].is_string())?,
            _ => return Err(Invalid),
        }
        require(self.id.is_some())?;
        let usage = if terminal {
            Some(completion(&event["response"])?)
        } else {
            None
        };
        self.finished = terminal;
        self.next += 1;
        Ok((format!("event: {name}\ndata: {event}\n\n"), usage))
    }
}
#[cfg(test)]
mod stream_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn require_sequence_and_response_identity() {
        let mut s = Stream::default();
        let alias = json!("review");
        let mut frame = json!({"type":"response.created","sequence_number":0,"response":{"object":"response","status":"in_progress","id":"resp_a","model":"private"}});
        let (wire, usage) = s.accept(frame.clone(), &alias).unwrap();
        assert!(usage.is_none() && !wire.contains("private"));
        assert!(s.accept(frame.clone(), &alias).is_err());
        frame["type"] = json!("response.completed");
        frame["response"]["status"] = json!("completed");
        frame["response"]["output"] = json!([]);
        frame["response"]["usage"] = json!({"input_tokens":3,"output_tokens":1,"total_tokens":4});
        frame["sequence_number"] = json!(2);
        assert!(s.accept(frame.clone(), &alias).is_err());
        frame["sequence_number"] = json!(1);
        frame["response"]["id"] = json!("resp_b");
        assert!(s.accept(frame.clone(), &alias).is_err());
        frame["response"]["id"] = json!("resp_a");
        assert_eq!(
            s.accept(frame.clone(), &alias).unwrap().1.unwrap().output,
            1
        );
        assert!(s.accept(frame, &alias).is_err());
    }
}
