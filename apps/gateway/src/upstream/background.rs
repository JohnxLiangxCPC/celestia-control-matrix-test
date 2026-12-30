//! Native job lookups reuse their original reservation. Provider output stays at the origin.
use super::{
    Endpoint, Error, Result,
    history::{Handle, Stored},
};
use axum::{
    Json,
    body::{Body, to_bytes},
    response::{IntoResponse, Response},
};
use gateway_control::quota::{Error as LedgerError, Ledger};
use gateway_llm::responses;
use gateway_runtime::ports::TokenUsage;
use serde_json::{Value, json};
use tokio::time::timeout;
use uuid::Uuid;

fn status(value: &Value) -> Result<&str> {
    if value["object"] != "response" || !value["id"].as_str().is_some_and(responses::response_id) {
        return Err(Error::BadReply);
    }
    value["status"]
        .as_str()
        .filter(|s| {
            matches!(
                *s,
                "queued" | "in_progress" | "completed" | "incomplete" | "cancelled" | "failed"
            )
        })
        .ok_or(Error::BadReply)
}
fn reply(mut value: Value, alias: &str) -> Response {
    value["model"] = json!(alias);
    if value["status"] == "failed" {
        value["error"] = json!({"code":"server_error","message":"upstream_failed"});
    }
    ([("cache-control", "no-store")], Json(value)).into_response()
}
pub(super) async fn create(
    ledger: &Ledger,
    reservation: Uuid,
    principal: &str,
    alias: &str,
    endpoint: &Endpoint,
    value: Value,
) -> Result<Response> {
    let state = status(&value)?;
    let usage = validated_usage(state, &value)?;
    let mut stored = Stored::parse(&value)?;
    // Publish an immediately terminal result only in the same transaction as
    // its accounting. A crash leaves a recoverable queued handle.
    let terminal = !matches!(state, "queued" | "in_progress");
    stored.status = Some(if terminal { "queued" } else { state }.to_owned());
    let waiting = terminal.then(|| std::mem::take(&mut stored.waiting));
    stored
        .save(ledger, reservation, principal, alias, endpoint)
        .await?;
    if let Some(calls) = waiting {
        ledger
            .observe_background(reservation, state, &calls, usage.as_ref())
            .await
            .map_err(observation_error)?;
    }
    Ok(reply(value, alias))
}

fn observation_error(error: LedgerError) -> Error {
    match error {
        LedgerError::Conflict | LedgerError::Invalid => Error::BadReply,
        _ => Error::Store,
    }
}

fn validated_usage(state: &str, value: &Value) -> Result<Option<TokenUsage>> {
    match state {
        "queued" | "in_progress" => {
            if !value["error"].is_null() || !value["output"].is_array() {
                return Err(Error::BadReply);
            }
            Ok(None)
        }
        "completed" | "incomplete" => responses::completion(value)
            .map(Some)
            .map_err(|_| Error::BadReply),
        _ if value["usage"].is_null() => Ok(None),
        _ => responses::usage(&value["usage"])
            .map(Some)
            .map_err(|_| Error::BadReply),
    }
}

async fn claim_cancel(ledger: &Ledger, reservation: Uuid) -> Result<bool> {
    let mut tx = ledger
        .tenant
        .begin(&ledger.pool)
        .await
        .map_err(|_| Error::Store)?;
    let changed=sqlx::query("UPDATE celestia.response_handles SET cancel_requested=true
        WHERE reservation_id=$1 AND job_status IN ('queued','in_progress') AND NOT cancel_requested")
        .bind(reservation).execute(&mut *tx).await.map_err(|_|Error::Store)?;
    tx.commit().await.map_err(|_| Error::Store)?;
    Ok(changed.rows_affected() == 1)
}

pub(crate) async fn fetch(
    endpoint: &Endpoint,
    ledger: &Ledger,
    handle: &Handle,
    id: &str,
    key: Uuid,
    cancel: bool,
) -> Result<Response> {
    let permit = endpoint.health.acquire(key).ok_or(Error::Offline)?;
    let (bytes, socket) = timeout(endpoint.timeout(), async {
        let mut socket = endpoint.open().await.inspect_err(|_| permit.offline())?;
        let mut path = format!("/v1/responses/{id}");
        let data = if cancel
            && matches!(handle.status.as_deref(), Some("queued" | "in_progress"))
            && claim_cancel(ledger, handle.reservation).await?
        {
            path.push_str("/cancel");
            json!({})
        } else {
            Value::Null
        };
        let body = endpoint.send(&mut socket, &path, data, &permit).await?;
        let bytes = to_bytes(Body::new(body), super::relay::RESPONSE_LIMIT)
            .await
            .map_err(|_| Error::BadReply)?;
        Ok::<_, Error>((bytes, socket))
    })
    .await
    .map_err(|_| Error::TimedOut)??;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::BadReply)?;
    if value["id"] != id {
        return Err(Error::BadReply);
    }
    if handle.status.is_some() {
        let state = status(&value)?;
        let usage = validated_usage(state, &value)?;
        let calls = Stored::parse(&value)?.waiting;
        if !handle.accounted(state, &calls, usage.as_ref()) {
            ledger
                .observe_background(handle.reservation, state, &calls, usage.as_ref())
                .await
                .map_err(observation_error)?;
        }
    } else {
        responses::completion(&value).map_err(|_| Error::BadReply)?;
    }
    endpoint.recycle(socket);
    Ok(reply(value, &handle.alias))
}
