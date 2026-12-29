use crate::{Scope, TaskId, V1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reservation {
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub schema_version: V1,
    #[serde(flatten)]
    pub scope: Scope,
    pub reservation_id: String,
    pub request_id: String,
    pub attempt_id: String,
    pub pricing_revision: u64,
    pub currency: String,
    #[schemars(regex(pattern = r"^(0|[1-9][0-9]{0,17})(\.[0-9]{1,12})?$"))]
    pub estimate: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UsageEvent {
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub schema_version: V1,
    pub event_id: String,
    pub kind: EventKind,
    #[serde(flatten)]
    pub scope: Scope,
    pub request_id: String,
    pub attempt_id: String,
    pub reservation_id: String,
    pub task_id: Option<TaskId>,
    pub provider: String,
    pub model: String,
    pub pricing_revision: u64,
    pub usage: Option<TokenUsage>,
    pub outcome: String,
    pub usage_status: UsageStatus,
    pub occurred_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TokenUsage {
    pub input_uncached: u64,
    pub input_cached: u64,
    pub output: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    #[serde(rename = "llm.usage")]
    LlmUsage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageStatus {
    Reported,
    Estimated,
    Missing,
}
