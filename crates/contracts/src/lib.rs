//! Shared API types and versioned events.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Only the v1 envelope is understood. Reject other versions before dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "u8", into = "u8")]
pub struct V1;

impl TryFrom<u8> for V1 {
    type Error = &'static str;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value == 1 {
            Ok(Self)
        } else {
            Err("unsupported schema version")
        }
    }
}

impl From<V1> for u8 {
    fn from(_: V1) -> Self {
        1
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Scope {
    pub org_id: String,
    pub project_id: String,
}

pub mod context;
pub use context::ExecutionContext;
pub mod snapshot;
pub use snapshot::{Policy, PolicySnapshot};
pub mod usage;
pub use usage::{EventKind, Reservation, TokenUsage, UsageEvent, UsageStatus};
pub mod operation;
pub use operation::{OperationOutcome, ToolOperation};
pub mod task;
pub use task::{TaskId, TaskProjection, TaskState, UpstreamTaskId};
pub mod error;
pub use error::{ErrorCode, GatewayError};
pub mod registry;
