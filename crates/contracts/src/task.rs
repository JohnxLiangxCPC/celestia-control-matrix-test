use crate::{Scope, V1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpstreamTaskId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskProjection {
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub schema_version: V1,
    #[serde(flatten)]
    pub scope: Scope,
    pub task_id: TaskId,
    pub upstream_id: Option<UpstreamTaskId>,
    pub agent_id: String,
    pub version: u64,
    pub state: TaskState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Submitted,
    Working,
    InputRequired,
    ApprovalRequired,
    CancelRequested,
    Unknown,
    Completed,
    Failed,
    Canceled,
}
