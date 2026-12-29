//! A2A 1.0 JSON-RPC requests. The caller authenticates and resolves the reviewed agent.
use crate::{
    card::Registration,
    tasks::{project, transition},
};
use gateway_contracts::{
    ErrorCode, ExecutionContext, GatewayError, TaskId, TaskProjection, TaskState, UpstreamTaskId,
    V1,
};
use gateway_runtime::ports::{Creation, Record, Result, TaskJournal};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub trait Backend {
    fn request(
        &self,
        url: &str,
        version: &str,
        rpc: Value,
    ) -> impl Future<Output = Result<Value>> + Send;
}

fn error(code: ErrorCode) -> GatewayError {
    GatewayError {
        code,
        message: "invalid agent response".into(),
        request_id: String::new(),
        retryable: false,
    }
}

pub struct Proxy<'a, J, B> {
    pub journal: &'a J,
    pub backend: &'a B,
    pub context: &'a ExecutionContext,
}

impl<J: TaskJournal, B: Backend> Proxy<'_, J, B> {
    pub async fn send(
        &self,
        agent: &Registration,
        key: &str,
        message: Value,
        deadline: i64,
    ) -> Result<Record> {
        self.send_once(agent, key, message, deadline)
            .await
            .map(|(record, _)| record)
    }

    /// Return dispatch ownership so a replay cannot restart child calls.
    pub async fn send_once(
        &self,
        agent: &Registration,
        key: &str,
        message: Value,
        deadline: i64,
    ) -> Result<(Record, bool)> {
        if key.is_empty() || !message.is_object() {
            return Err(error(ErrorCode::InvalidContent));
        }
        let digest = format!(
            "{:x}",
            Sha256::digest(json!([agent.id, message]).to_string())
        );
        let initial = Record {
            task: TaskProjection {
                schema_version: V1,
                scope: self.context.scope.clone(),
                task_id: TaskId(Uuid::new_v4().to_string()),
                upstream_id: None,
                agent_id: agent.id.clone(),
                version: 1,
                state: TaskState::Submitted,
            },
            backend: agent.backend.clone(),
            remote_context: None,
            native: None,
        };
        if let Some(existing) = self
            .journal
            .create(
                self.context,
                Creation {
                    record: &initial,
                    idempotency_key: key,
                    digest: &digest,
                    deadline,
                },
            )
            .await?
        {
            return Ok((existing, false));
        }
        self.request(initial, "SendMessage", json!({"message":message}))
            .await
            .map(|r| (r, true))
    }

    pub async fn query(&self, id: &TaskId) -> Result<Record> {
        let record = self.journal.load(self.context, id).await?;
        if matches!(
            record.task.state,
            TaskState::Completed | TaskState::Failed | TaskState::Canceled
        ) {
            return Ok(record);
        }
        let external = record
            .task
            .upstream_id
            .clone()
            .ok_or_else(|| error(ErrorCode::Unavailable))?;
        self.request(record, "GetTask", json!({"id":external}))
            .await
    }

    pub async fn cancel(&self, id: &TaskId) -> Result<Record> {
        let mut record = self.journal.load(self.context, id).await?;
        if !transition(&record.task.state, &TaskState::CancelRequested, false) {
            return Err(error(ErrorCode::Conflict));
        }
        let external = record
            .task
            .upstream_id
            .clone()
            .ok_or_else(|| error(ErrorCode::Unavailable))?;
        record.task.state = TaskState::CancelRequested;
        let version = record.task.version;
        if !self
            .journal
            .advance(
                self.context,
                &record,
                &format!("cancel-{version}"),
                version,
                true,
            )
            .await?
        {
            return Err(error(ErrorCode::Conflict));
        }
        record.task.version += 1;
        self.request(record, "CancelTask", json!({"id":external}))
            .await
    }

    async fn request(&self, record: Record, method: &str, params: Value) -> Result<Record> {
        let event = Uuid::new_v4().to_string();
        let rpc = json!({"id":event,"method":method,"jsonrpc":"2.0","params":params});
        let version = record.task.version;
        let result = match self.backend.request(&record.backend, "1.0", rpc).await {
            Ok(reply)
                if reply["id"] == event
                    && reply["jsonrpc"] == "2.0"
                    && reply.get("result").is_some() =>
            {
                Some(reply["result"].clone())
            }
            _ => None,
        };
        self.apply(record, &event, version, result, method == "GetTask")
            .await
    }

    pub async fn apply(
        &self,
        mut record: Record,
        event: &str,
        expected: u64,
        result: Option<Value>,
        authoritative: bool,
    ) -> Result<Record> {
        let next = match &result {
            Some(value) if value.get("message").is_some() && record.task.upstream_id.is_none() => {
                TaskState::Completed
            }
            Some(value) => {
                let task = value.get("task").unwrap_or(value);
                let id = task["id"]
                    .as_str()
                    .ok_or_else(|| error(ErrorCode::InvalidContent))?;
                if record
                    .task
                    .upstream_id
                    .as_ref()
                    .is_some_and(|old| old.0 != id)
                {
                    return Err(error(ErrorCode::Conflict));
                }
                record.task.upstream_id = Some(UpstreamTaskId(id.into()));
                record.remote_context = task["contextId"].as_str().map(String::from);
                project(task["status"]["state"].as_str().unwrap_or(""))
                    .ok_or_else(|| error(ErrorCode::InvalidContent))?
            }
            None => TaskState::Unknown,
        };
        let valid = transition(&record.task.state, &next, authoritative)
            || (record.task.state == TaskState::Submitted
                && next == TaskState::Submitted
                && record.task.upstream_id.is_some())
            || (authoritative
                && next == record.task.state
                && matches!(next, TaskState::Working | TaskState::Submitted));
        record.task.state = next;
        record.native = result;
        self.journal
            .advance(self.context, &record, event, expected, valid)
            .await?;
        self.journal.load(self.context, &record.task.task_id).await
    }
}
