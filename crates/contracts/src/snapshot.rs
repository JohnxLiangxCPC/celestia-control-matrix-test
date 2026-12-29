use crate::{Scope, V1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PolicySnapshot {
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub schema_version: V1,
    #[serde(flatten)]
    pub scope: Scope,
    pub revision: u64,
    pub digest: String,
    pub expires_at: u64,
    pub pricing_revision: u64,
    pub policies: Vec<Policy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Policy {
    pub principal: String,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}
