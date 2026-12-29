//! Bounded input schemas for the stateless tool subset. Unsupported schemas
//! are rejected at registration, before any tool can be listed.
use gateway_contracts::Scope;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: &str = "2026-07-28";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    Write,
    ApprovalRequired,
}

#[derive(Debug, Clone)]
pub struct Tool {
    pub server: String,
    pub operation: String,
    pub version: String,
    pub destination: String,
    pub effect: Effect,
    pub input: Value,
}

pub struct Catalog {
    pub scope: Scope,
    pub revision: u64,
    pub(crate) tools: BTreeMap<String, Tool>,
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 60
        && !s.contains("__")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn schema_ok(schema: &Value) -> bool {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return false;
    };
    let Some(required) = schema.get("required").and_then(Value::as_array) else {
        return false;
    };
    schema["type"] == "object"
        && schema["additionalProperties"] == false
        && schema.as_object().is_some_and(|obj| obj.len() == 4)
        && required.iter().all(|key| {
            key.as_str()
                .is_some_and(|name| properties.contains_key(name))
        })
        && properties.iter().all(|(name, shape)| {
            identifier(name)
                && ["string", "integer", "boolean"]
                    .iter()
                    .any(|ty| shape == &json!({"type":ty}))
        })
        && schema.to_string().len() <= 16384
}

impl Tool {
    pub fn accepts(&self, args: &Value) -> bool {
        let Some(values) = args.as_object() else {
            return false;
        };
        self.input["required"].as_array().is_some_and(|keys| {
            keys.iter()
                .all(|k| k.as_str().is_some_and(|key| values.contains_key(key)))
        }) && values.iter().all(
            |(key, v)| match self.input["properties"][key]["type"].as_str() {
                Some("integer") => v.is_i64() || v.is_u64(),
                Some("string") => v.is_string(),
                Some("boolean") => v.is_boolean(),
                _ => false,
            },
        )
    }
}

impl Catalog {
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }
    pub fn build(
        scope: Scope,
        revision: u64,
        allowed: &BTreeSet<String>,
        entries: Vec<Tool>,
    ) -> Result<Self, &'static str> {
        let mut tools = BTreeMap::new();
        for tool in entries {
            if tool.version != VERSION || !identifier(&tool.server) || !identifier(&tool.operation)
            {
                return Err("invalid tool registration");
            }
            if !allowed.contains(&tool.destination)
                || !tool.destination.starts_with("https://")
                || tool.destination.contains(['@', '#', '?'])
            {
                return Err("unapproved tool destination");
            }
            if !schema_ok(&tool.input) {
                return Err("unsupported input schema");
            }
            let name = format!("{}__{}", tool.server, tool.operation);
            if tools.insert(name, tool).is_some() {
                return Err("duplicate public tool");
            }
        }
        Ok(Self {
            scope,
            revision,
            tools,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_ambiguous_names_external_refs_and_unapproved_destinations() {
        let tool = Tool {
            server: "github".into(),
            operation: "read_pr".into(),
            version: VERSION.into(),
            destination: "https://mock.invalid/tools".into(),
            effect: Effect::Read,
            input: json!({"type":"object","properties":{"pr":{"type":"integer"}},"required":["pr"],"additionalProperties":false}),
        };
        let allowed = [tool.destination.clone()].into();
        let build = |entries| {
            Catalog::build(
                Scope {
                    org_id: "a".into(),
                    project_id: "1".into(),
                },
                1,
                &allowed,
                entries,
            )
        };
        assert!(build(vec![tool.clone()]).is_ok());
        assert!(build(vec![tool.clone(), tool.clone()]).is_err());
        assert!(tool.accepts(&json!({"pr":1})));
        assert!(!tool.accepts(&json!({"pr":"1"})));
        let mut wrong = tool.clone();
        wrong.destination = "https://elsewhere.invalid".into();
        assert!(build(vec![wrong]).is_err());
        let mut external = tool;
        external.input["properties"]["pr"] = json!({"$ref":"https://elsewhere.invalid/schema"});
        assert!(build(vec![external]).is_err());
    }
}
