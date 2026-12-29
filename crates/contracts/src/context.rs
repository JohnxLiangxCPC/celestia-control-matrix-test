use crate::{Scope, TaskId, V1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExecutionContext {
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub schema_version: V1,
    pub request_id: String,
    pub trace_id: String,
    #[serde(flatten)]
    pub scope: Scope,
    pub principal_id: String,
    pub subject_id: String,
    pub key_id: String,
    pub agent_id: Option<String>,
    pub task_id: Option<TaskId>,
    pub parent_task_id: Option<TaskId>,
    pub delegation_depth: u8,
    pub policy_revision: u64,
}
