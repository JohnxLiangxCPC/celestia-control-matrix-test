//! Authenticated journal adapters used only by data services.
use crate::{mesh::Client, ports::*};
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

fn error(code: StatusCode) -> GatewayError {
    GatewayError {
        code: match code {
            StatusCode::CONFLICT => ErrorCode::Conflict,
            StatusCode::NOT_FOUND => ErrorCode::NotFound,
            StatusCode::FORBIDDEN => ErrorCode::Forbidden,
            StatusCode::TOO_MANY_REQUESTS => ErrorCode::RateLimited,
            _ => ErrorCode::Unavailable,
        },
        request_id: String::new(),
        retryable: false,
        message: "journal unavailable".into(),
    }
}
fn decode<T: serde::de::DeserializeOwned>(raw: Value) -> Result<T> {
    serde_json::from_value(raw).map_err(|_| error(StatusCode::SERVICE_UNAVAILABLE))
}
impl OperationJournal for Client {
    async fn claim(
        &self,
        ctx: &ExecutionContext,
        id: &str,
        tool: &str,
        digest: &str,
        effect: &str,
    ) -> Result<Registration> {
        let result=self.rpc(Method::POST,"/internal/v1/operations",json!({"request_id":ctx.request_id,"operation_id":id,"tool":tool,"effect":effect,"input_digest":digest})).await.map_err(error)?;
        decode(result["registration"].clone())
    }
    async fn finish(
        &self,
        ctx: &ExecutionContext,
        id: &str,
        outcome: OperationOutcome,
    ) -> Result<()> {
        self.rpc(
            Method::PATCH,
            &format!("/internal/v1/operations/{id}"),
            json!({"request_id":ctx.request_id,"outcome":outcome,"expected_version":1}),
        )
        .await
        .map_err(error)?;
        Ok(())
    }
}
impl TaskJournal for Client {
    async fn create(&self, ctx: &ExecutionContext, c: Creation<'_>) -> Result<Option<Record>> {
        let result=self.rpc(Method::POST,"/internal/v1/tasks",json!({"request_id":ctx.request_id,"record":c.record,"idempotency_key":c.idempotency_key,"digest":c.digest})).await.map_err(error)?;
        decode(result["existing"].clone())
    }
    async fn load(&self, ctx: &ExecutionContext, id: &TaskId) -> Result<Record> {
        if !id.0.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(error(StatusCode::NOT_FOUND));
        }
        decode(
            self.rpc(
                Method::GET,
                &format!("/internal/v1/tasks/{}?request_id={}", id.0, ctx.request_id),
                Value::Null,
            )
            .await
            .map_err(error)?,
        )
    }
    async fn advance(
        &self,
        ctx: &ExecutionContext,
        record: &Record,
        event: &str,
        expected: u64,
        valid: bool,
    ) -> Result<bool> {
        let result=self.rpc(Method::PATCH,&format!("/internal/v1/tasks/{}",record.task.task_id.0),json!({"request_id":ctx.request_id,"record":record,"event":event,"valid":valid,"expected_version":expected,"state":record.task.state})).await.map_err(error)?;
        decode(result["accepted"].clone())
    }
}
