use crate::{Scope, V1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolOperation {
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub schema_version: V1,
    #[serde(flatten)]
    pub scope: Scope,
    pub operation_id: String,
    pub tool: String,
    pub input_digest: String,
    pub version: u64,
    pub outcome: OperationOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OperationOutcome {
    Registered,
    Dispatched,
    Succeeded,
    Failed,
    Unknown,
}
