//! Transport-independent service boundaries. Scope comes from the trusted caller.
pub use gateway_contracts::{
    ExecutionContext, GatewayError, OperationOutcome, PolicySnapshot, Reservation, Scope, TaskId,
    TaskProjection, ToolOperation, UsageEvent,
};
use std::sync::Arc;

pub type Result<T> = std::result::Result<T, GatewayError>;

pub trait Clock {
    fn now_ms(&self) -> u64;
}

pub trait IdSource {
    fn next_id(&mut self) -> String;
}

pub trait SnapshotSource {
    fn fetch(&mut self, scope: &Scope, known_revision: u64) -> Result<Option<Arc<PolicySnapshot>>>;
}

pub trait Authorizer {
    fn authorize(
        &mut self,
        credential: &str,
        action: &str,
        resource: &str,
    ) -> Result<ExecutionContext>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub scope: Scope,
    pub request_id: String,
    pub attempt_id: String,
    pub pricing_revision: u64,
    pub currency: String,
    pub estimate: String,
}

pub trait QuotaClient {
    fn reserve(&mut self, attempt: Attempt) -> Result<Reservation>;
    fn release_undispatched(&mut self, scope: &Scope, attempt_id: &str) -> Result<()>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ack {
    Accepted,
    Duplicate,
    Rejected,
}

pub trait UsageSink {
    fn submit(&mut self, events: &[UsageEvent]) -> Result<Vec<(String, Ack)>>;
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Registration {
    Registered,
    Existing(OperationOutcome),
}

pub trait OperationStore {
    fn register(
        &mut self,
        scope: &Scope,
        id: &str,
        tool: &str,
        digest: &str,
    ) -> Result<Registration>;
    fn update(&mut self, operation: ToolOperation, expected_version: u64) -> Result<ToolOperation>;
}

pub trait TaskStore {
    fn get(&mut self, scope: &Scope, id: &TaskId) -> Result<TaskProjection>;
    fn save(&mut self, task: TaskProjection, expected_version: u64) -> Result<TaskProjection>;
}

pub use gateway_contracts::{TokenUsage, registry};

/// Durable dispatch barrier. A claim must commit before exposing the tool call.
pub trait OperationJournal {
    fn claim(
        &self,
        context: &ExecutionContext,
        id: &str,
        tool: &str,
        digest: &str,
        effect: &str,
    ) -> impl std::future::Future<Output = Result<Registration>> + Send;
    fn finish(
        &self,
        context: &ExecutionContext,
        id: &str,
        outcome: OperationOutcome,
    ) -> impl std::future::Future<Output = Result<()>> + Send;
}

pub use gateway_contracts::{ErrorCode, TaskState, UpstreamTaskId, V1};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Record {
    pub task: TaskProjection,
    pub backend: String,
    pub remote_context: Option<String>,
    pub native: Option<serde_json::Value>,
}

pub struct Creation<'a> {
    pub record: &'a Record,
    pub idempotency_key: &'a str,
    pub digest: &'a str,
    pub deadline: i64,
}

pub trait TaskJournal {
    fn create(
        &self,
        ctx: &ExecutionContext,
        creation: Creation<'_>,
    ) -> impl Future<Output = Result<Option<Record>>> + Send;
    fn load(
        &self,
        ctx: &ExecutionContext,
        id: &TaskId,
    ) -> impl Future<Output = Result<Record>> + Send;
    fn advance(
        &self,
        ctx: &ExecutionContext,
        record: &Record,
        event: &str,
        expected: u64,
        valid: bool,
    ) -> impl Future<Output = Result<bool>> + Send;
}
