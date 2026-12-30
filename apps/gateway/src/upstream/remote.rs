//! Provider-hosted read tools require two grants and a single-use client decision.
use super::{
    Binding, Endpoint, Error, Result,
    history::{Handle, Stored},
};
use gateway_control::quota::Ledger;
use gateway_llm::responses;
use gateway_mcp::catalog::{Catalog, Effect, Tool, VERSION};
use gateway_runtime::ports::{
    ExecutionContext, Scope, TokenUsage,
    registry::{Binding as Registered, Draft},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Read {
    server_label: String,
    server_url: String,
    operation: String,
    parameters: Value,
}
impl Read {
    fn tool(&self) -> Tool {
        Tool {
            server: self.server_label.clone(),
            operation: self.operation.clone(),
            version: VERSION.into(),
            destination: self.server_url.clone(),
            effect: Effect::Read,
            input: self.parameters.clone(),
        }
    }
}
pub(super) fn registered(
    bindings: &[Binding],
) -> std::result::Result<Vec<Registered>, &'static str> {
    let mut result = Vec::new();
    for b in bindings {
        let entries: Vec<_> = b.reviewed_reads.iter().map(Read::tool).collect();
        for t in &entries {
            let uri: axum::http::Uri = t
                .destination
                .parse()
                .map_err(|_| "invalid read destination")?;
            if uri.host().is_none()
                || uri.scheme_str() != Some("https")
                || b.storage_deployment.is_none()
            {
                return Err("unbound remote tool");
            }
            result.push(Registered {
                name: format!("{}__{}", t.server, t.operation),
                backend: t.server.clone(),
                version: VERSION.into(),
            });
        }
        Catalog::build(
            Scope {
                org_id: String::new(),
                project_id: String::new(),
            },
            0,
            &entries.iter().map(|t| t.destination.clone()).collect(),
            entries,
        )?;
    }
    Ok(result)
}

pub(crate) struct Remote {
    label: String,
    operation: String,
    url: String,
    scope: String,
    decision: Option<(Uuid, String, bool)>,
}
impl Remote {
    pub fn parse(data: &Value, previous: Option<&Handle>) -> Result<Option<Self>> {
        let Some(tool) = responses::remote(data) else {
            if previous.is_some_and(|h| h.remote.is_some()) {
                return Err(Error::Invalid);
            }
            return Ok(None);
        };
        let scope = tool.to_string();
        let decision = if let Some(parent) = previous {
            if parent.remote.as_ref() != Some(&scope) {
                return Err(Error::Invalid);
            }
            let id = parent.approval.as_ref().ok_or(Error::Invalid)?;
            if parent.consumed {
                return Err(Error::Consumed);
            }
            let input = data["input"]
                .as_array()
                .filter(|a| a.len() == 1)
                .ok_or(Error::Invalid)?;
            let item = &input[0];
            if item["type"] != "mcp_approval_response"
                || item["approval_request_id"] != *id
                || item.as_object().is_none_or(|o| o.len() != 3)
            {
                return Err(Error::Invalid);
            }
            Some((
                parent.reservation,
                id.clone(),
                item["approve"].as_bool().ok_or(Error::Invalid)?,
            ))
        } else {
            None
        };
        Ok(Some(Self {
            scope,
            decision,
            label: tool["server_label"].as_str().ok_or(Error::Invalid)?.into(),
            operation: tool["allowed_tools"][0]
                .as_str()
                .ok_or(Error::Invalid)?
                .into(),
            url: tool["server_url"].as_str().ok_or(Error::Invalid)?.into(),
        }))
    }
    pub fn name(&self) -> String {
        format!("{}__{}", self.label, self.operation)
    }
    pub fn allowed(&self, ctx: &ExecutionContext, draft: &Draft) -> bool {
        let name = self.name();
        let permission = format!("tool:{name}");
        ctx.task_id.is_none()
            && draft
                .tools
                .iter()
                .any(|t| t.name == name && t.backend == self.label && t.version == VERSION)
            && draft.policies.iter().any(|p| {
                p.principal == ctx.principal_id
                    && p.allow.contains(&permission)
                    && !p.deny.contains(&permission)
            })
    }
    pub fn matches(&self, e: &Endpoint) -> bool {
        self.bound(e).is_some()
    }
    fn bound(&self, e: &Endpoint) -> Option<Tool> {
        e.config
            .reviewed_reads
            .iter()
            .find(|t| {
                t.server_url == self.url
                    && t.server_label == self.label
                    && t.operation == self.operation
            })
            .map(Read::tool)
    }
    pub async fn consume(&self, ledger: &Ledger) -> Result<()> {
        let Some((reservation, id, _)) = &self.decision else {
            return Ok(());
        };
        let mut tx = ledger
            .tenant
            .begin(&ledger.pool)
            .await
            .map_err(|_| Error::Store)?;
        let changed = sqlx::query(
            "UPDATE celestia.response_handles SET consumed=true
             WHERE reservation_id=$1 AND approval_id=$2 AND NOT consumed AND expires_at>now()",
        )
        .bind(reservation)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Store)?;
        if changed.rows_affected() != 1 {
            return Err(Error::Consumed);
        }
        tx.commit().await.map_err(|_| Error::Store)
    }

    pub(super) fn receipt(&self, e: &Endpoint, value: &Value) -> Result<(TokenUsage, Stored)> {
        let rule = self.bound(e).ok_or(Error::BadReply)?;
        let mut stored = Stored::parse(value)?;
        stored.remote = Some(self.scope.clone());
        let mut executed = false;
        let mut ordinary = Vec::new();
        for item in value["output"].as_array().ok_or(Error::BadReply)? {
            let kind = item["type"].as_str().ok_or(Error::BadReply)?;
            if matches!(kind, "message" | "reasoning") {
                ordinary.push(item.clone());
                continue;
            }
            if item["server_label"] != self.label {
                return Err(Error::BadReply);
            }
            if kind == "mcp_list_tools" {
                let tools = item["tools"].as_array().ok_or(Error::BadReply)?;
                if tools
                    .iter()
                    .any(|t| t["name"] != self.operation || t["input_schema"] != rule.input)
                {
                    return Err(Error::BadReply);
                }
                continue;
            }
            let args: Value =
                serde_json::from_str(item["arguments"].as_str().ok_or(Error::BadReply)?)
                    .map_err(|_| Error::BadReply)?;
            if item["name"] != self.operation || !rule.accepts(&args) {
                return Err(Error::BadReply);
            }
            match kind {
                "mcp_approval_request" if stored.approval.is_none() => {
                    stored.approval = Some(
                        item["id"]
                            .as_str()
                            .filter(|v| {
                                !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control)
                            })
                            .ok_or(Error::BadReply)?
                            .into(),
                    );
                }
                "mcp_call"
                    if !executed
                        && self.decision.as_ref().is_some_and(|(_, id, approved)| {
                            *approved && item["approval_request_id"] == *id
                        }) =>
                {
                    executed = true;
                }
                _ => return Err(Error::BadReply),
            }
        }
        let mut base = value.clone();
        base["output"] = Value::Array(ordinary);
        Ok((
            responses::completion(&base).map_err(|_| Error::BadReply)?,
            stored,
        ))
    }
}
