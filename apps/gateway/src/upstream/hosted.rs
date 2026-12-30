//! One metered hosted capability per stateless synchronous provider request.
use super::{Endpoint, Error, Result};
use gateway_runtime::ports::{ExecutionContext, TokenUsage, registry::Draft};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Capabilities {
    #[serde(default)]
    web_search: bool,
    #[serde(default)]
    vector_stores: BTreeSet<String>,
    #[serde(default)]
    containers: BTreeSet<String>,
    owner: Option<Uuid>,
}
impl Capabilities {
    pub(super) fn enabled(&self) -> bool {
        self.web_search || !self.vector_stores.is_empty() || !self.containers.is_empty()
    }
    pub(super) fn owned(&self, project: Uuid) -> bool {
        self.owner == Some(project)
    }
}
pub(crate) struct Tool {
    pub kind: String,
    resource: Option<String>,
}
impl Tool {
    pub fn parse(payload: &Value) -> Option<Self> {
        let tool = gateway_llm::responses::hosted(payload)?;
        Some(Self {
            kind: tool["type"].as_str()?.into(),
            resource: tool["container"]
                .as_str()
                .or_else(|| tool["vector_store_ids"][0].as_str())
                .map(String::from),
        })
    }
    pub fn name(&self) -> String {
        format!("hosted__{}", self.kind)
    }
    pub fn allowed(&self, ctx: &ExecutionContext, draft: &Draft) -> bool {
        let name = self.name();
        let grant = format!("tool:{name}");
        ctx.task_id.is_none()
            && draft
                .tools
                .iter()
                .any(|t| t.name == name && t.version == "hosted-v1" && t.backend == "hosted")
            && draft.policies.iter().any(|p| {
                p.principal == ctx.principal_id
                    && p.allow.contains(&grant)
                    && !p.deny.contains(&grant)
            })
    }
    pub fn matches(&self, endpoint: &Endpoint) -> bool {
        let c = &endpoint.config.hosted;
        match (self.kind.as_str(), &self.resource) {
            ("web_search", None) => c.web_search,
            ("file_search", Some(v)) => v.starts_with("vs_") && c.vector_stores.contains(v),
            ("code_interpreter", Some(v)) => v.starts_with("cntr_") && c.containers.contains(v),
            _ => false,
        }
    }
    pub fn receipt(&self, value: &Value) -> Result<(TokenUsage, bool)> {
        let mut base = value.clone();
        let mut used = false;
        let mut ordinary = Vec::new();
        let call = format!("{}_call", self.kind);
        for mut item in base["output"]
            .as_array_mut()
            .ok_or(Error::BadReply)?
            .drain(..)
        {
            if item["type"] == call {
                if used
                    || item["status"] != "completed"
                    || item["id"].as_str().is_none_or(str::is_empty)
                {
                    return Err(Error::BadReply);
                }
                if self.kind == "code_interpreter"
                    && item["container_id"].as_str() != self.resource.as_deref()
                {
                    return Err(Error::BadReply);
                }
                used = true;
                continue;
            }
            if item["type"] == "message" {
                for part in item["content"].as_array_mut().ok_or(Error::BadReply)? {
                    if let Some(annotations) = part["annotations"].as_array_mut() {
                        for a in annotations.iter() {
                            if !used
                                || !match (self.kind.as_str(), a["type"].as_str()) {
                                    ("web_search", Some("url_citation")) => {
                                        a["url"].as_str().is_some_and(|s| s.starts_with("https://"))
                                    }
                                    ("file_search", Some("file_citation")) => {
                                        a["file_id"].is_string()
                                    }
                                    ("code_interpreter", Some("container_file_citation")) => {
                                        a["container_id"].as_str() == self.resource.as_deref()
                                    }
                                    _ => false,
                                }
                            {
                                return Err(Error::BadReply);
                            }
                        }
                        annotations.clear();
                    }
                }
            } else if item["type"] != "reasoning" {
                return Err(Error::BadReply);
            }
            ordinary.push(item);
        }
        base["output"] = json!(ordinary);
        let usage = gateway_llm::responses::completion(&base).map_err(|_| Error::BadReply)?;
        Ok((usage, used))
    }
}
