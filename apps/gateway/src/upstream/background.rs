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
use gateway_control::quota::{Ledger, settle::Posting};
use gateway_llm::responses;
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
    let mut stored = Stored::parse(&value)?;
    stored.status = Some(state.to_owned());
    stored
        .save(ledger, reservation, principal, alias, endpoint)
        .await?;
    observe(ledger, reservation, &value).await?;
    Ok(reply(value, alias))
}

async fn observe(ledger: &Ledger, reservation: Uuid, value: &Value) -> Result<()> {
    let state = status(value)?;
    let usage = match state {
        "queued" | "in_progress" => {
            if !value["error"].is_null() || !value["output"].is_array() {
                return Err(Error::BadReply);
            }
            None
        }
        "completed" | "incomplete" => {
            Some(responses::completion(value).map_err(|_| Error::BadReply)?)
        }
        _ if value["usage"].is_null() => {
            ledger
                .uncertain(reservation)
                .await
                .map_err(|_| Error::Store)?;
            None
        }
        _ => Some(responses::usage(&value["usage"]).map_err(|_| Error::BadReply)?),
    };
    if let Some(usage) = usage {
        // A stable event ID makes concurrent polls and recovery idempotent.
        let outcome = ledger
            .settle(reservation, reservation, &usage)
            .await
            .map_err(|_| Error::Store)?;
        if outcome == Posting::Quarantined {
            return Err(Error::BadReply);
        }
    }
    let mut tx = ledger
        .tenant
        .begin(&ledger.pool)
        .await
        .map_err(|_| Error::Store)?;
    let updated = sqlx::query(
        "UPDATE celestia.response_handles SET job_status=$2,waiting=$3
        WHERE reservation_id=$1 AND (job_status=$2 OR job_status='queued'
          OR (job_status='in_progress' AND $2 <> 'queued'))",
    )
    .bind(reservation)
    .bind(state)
    .bind(Stored::parse(value)?.waiting)
    .execute(&mut *tx)
    .await
    .map_err(|_| Error::Store)?;
    if updated.rows_affected() != 1 {
        return Err(Error::BadReply);
    }
    tx.commit().await.map_err(|_| Error::Store)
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
    let bytes = timeout(endpoint.timeout(), async {
        let socket = endpoint.open().await.inspect_err(|_| permit.offline())?;
        let mut path = format!("/v1/responses/{id}");
        let data = if cancel && claim_cancel(ledger, handle.reservation).await? {
            path.push_str("/cancel");
            json!({})
        } else {
            Value::Null
        };
        let body = endpoint.send(socket, &path, data, &permit).await?;
        to_bytes(Body::new(body), super::relay::RESPONSE_LIMIT)
            .await
            .map_err(|_| Error::BadReply)
    })
    .await
    .map_err(|_| Error::TimedOut)??;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::BadReply)?;
    if value["id"] != id {
        return Err(Error::BadReply);
    }
    if handle.status.is_some() {
        observe(ledger, handle.reservation, &value).await?;
    } else {
        responses::completion(&value).map_err(|_| Error::BadReply)?;
    }
    Ok(reply(value, &handle.alias))
}
