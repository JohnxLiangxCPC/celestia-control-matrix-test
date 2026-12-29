use super::*;
use gateway_control::{
    quota::{Error, Ledger, reserve::Hold, settle::Posting},
    store::{operations::Journal, tasks::Tasks},
};
use gateway_runtime::ports::{
    Creation, ErrorCode, GatewayError, OperationJournal, Record, TaskId, TaskJournal, TaskState,
    TokenUsage,
};

fn map(e: GatewayError) -> Code {
    match e.code {
        ErrorCode::RateLimited => Code::TOO_MANY_REQUESTS,
        ErrorCode::NotFound => Code::NOT_FOUND,
        ErrorCode::Conflict => Code::CONFLICT,
        ErrorCode::InvalidContent => BAD,
        ErrorCode::Forbidden => DENY,
        _ => FAIL,
    }
}
fn parse(s: &str) -> Result<Uuid, Code> {
    s.parse().map_err(|_| BAD)
}
fn validate_task(ctx: &ExecutionContext, agent: &str, input: &Value) -> Result<Record, Code> {
    let record: Record = serde_json::from_value(input["record"].clone()).map_err(|_| BAD)?;
    if record.task.scope != ctx.scope
        || record.task.agent_id != agent
        || record.backend != "https://review.invalid"
    {
        return Err(DENY);
    }
    Ok(record)
}
impl App {
    pub(super) async fn call(
        &self,
        peer: &Peer,
        method: &Method,
        path: &[&str],
        body: &Value,
    ) -> Result<Value, Code> {
        let kind = path.first().ok_or(BAD)?;
        if !peer.permits(kind) {
            return Err(DENY);
        }
        let tenant = self.scope();
        let ledger = Ledger {
            pool: self.pool().clone(),
            tenant,
        };
        if *kind == "usage-events" && method == Method::POST {
            let batch = body
                .as_array()
                .filter(|rows| !rows.is_empty() && rows.len() <= 32)
                .ok_or(BAD)?;
            let mut results = vec![];
            for row in batch {
                let id = uuid(row, "reservation_id")?;
                let event = uuid(row, "event_id")?;
                let (ctx, _) = self.receipt(peer, row).await?;
                self.verify_hold(&ctx, id, row).await?;
                let usage: TokenUsage =
                    serde_json::from_value(row["usage"].clone()).map_err(|_| BAD)?;
                let status = match ledger.settle(id, event, &usage).await.map_err(|_| FAIL)? {
                    Posting::Posted(_) => "accepted",
                    Posting::Duplicate => "duplicate",
                    Posting::Quarantined => "rejected",
                };
                results.push(json!({"status":status,"event_id":event}));
            }
            return Ok(Value::Array(results));
        }
        let (ctx, resource) = self.receipt(peer, body).await?;
        let ok = json!({"status":"accepted"});
        match (method, path) {
            (&Method::POST, ["reservations"]) => {
                if body["currency"] != "USD"
                    || body["org_id"] != PROJECT
                    || body["project_id"] != PROJECT
                    || body["pricing_revision"] != 1
                    || resource != "review"
                {
                    return Err(DENY);
                }
                let estimate = ledger
                    .upper_bound("text-v1", "local", "mock-text", 1000, 200)
                    .await
                    .map_err(|_| FAIL)?;
                if body["estimate"] != estimate.to_string() {
                    return Err(BAD);
                }
                let hold = Hold {
                    request: parse(&ctx.request_id)?,
                    attempt: uuid(body, "attempt_id")?,
                    key: Some(parse(&ctx.key_id)?),
                    task: ctx.task_id.as_ref().map(|id| parse(&id.0)).transpose()?,
                    rate: "text-v1".into(),
                    estimate,
                };
                let id = ledger
                    .reserve(&hold, now() as i64)
                    .await
                    .map_err(|e| match e {
                        Error::Conflict => Code::CONFLICT,
                        Error::Exhausted => Code::TOO_MANY_REQUESTS,
                        _ => FAIL,
                    })?;
                Ok(
                    json!({"schema_version":1,"reservation_id":id,"org_id":PROJECT,"project_id":PROJECT,"request_id":ctx.request_id,"attempt_id":hold.attempt,"pricing_revision":1,"estimate":estimate,"currency":"USD"}),
                )
            }
            (&Method::POST, ["reservations", id, action]) => {
                let id = parse(id)?;
                self.verify_hold(&ctx, id, body).await?;
                match *action {
                    "dispatch" => {
                        if !ledger.dispatch(id).await.map_err(|_| FAIL)? {
                            return Err(Code::CONFLICT);
                        }
                    }
                    "release" if body["reason"] == "not_dispatched" => {
                        ledger.release(id).await.map_err(|_| Code::CONFLICT)?
                    }
                    "pending" => ledger.uncertain(id).await.map_err(|_| FAIL)?,
                    _ => return Err(BAD),
                }
                Ok(ok)
            }
            (&Method::POST, ["operations"]) => {
                if body["tool"] != resource || body["effect"] != "read" {
                    return Err(DENY);
                }
                let result = Journal(self.pool().clone())
                    .claim(
                        &ctx,
                        string(body, "operation_id")?,
                        &resource,
                        string(body, "input_digest")?,
                        "read",
                    )
                    .await
                    .map_err(map)?;
                Ok(
                    json!({"registration":result,"schema_version":1,"org_id":PROJECT,"project_id":PROJECT,"operation_id":body["operation_id"],"tool":resource,"input_digest":body["input_digest"],"version":1,"outcome":"dispatched"}),
                )
            }
            (&Method::PATCH, ["operations", id]) => {
                if body["expected_version"] != 1 {
                    return Err(Code::PRECONDITION_FAILED);
                }
                Journal(self.pool().clone())
                    .finish(
                        &ctx,
                        id,
                        serde_json::from_value(body["outcome"].clone()).map_err(|_| BAD)?,
                    )
                    .await
                    .map_err(map)?;
                Ok(ok)
            }
            (&Method::POST, ["delegations"]) => self.delegate(&ctx, &resource, body).await,
            (&Method::POST, ["tasks"]) => {
                let record = validate_task(&ctx, &resource, body)?;
                if record.task.state != TaskState::Submitted
                    || record.task.version != 1
                    || record.task.upstream_id.is_some()
                {
                    return Err(BAD);
                }
                let created = Tasks(self.pool().clone())
                    .admit(
                        &ctx,
                        Creation {
                            record: &record,
                            idempotency_key: string(body, "idempotency_key")?,
                            digest: string(body, "digest")?,
                            deadline: now() as i64 + 300,
                        },
                        Some(16),
                    )
                    .await
                    .map_err(map)?;
                Ok(json!({"existing":created}))
            }
            (&Method::GET, ["tasks", id]) => {
                let record = Tasks(self.pool().clone())
                    .load(&ctx, &TaskId(id.to_string()))
                    .await
                    .map_err(map)?;
                if record.task.agent_id != resource {
                    return Err(DENY);
                }
                Ok(json!(record))
            }
            (&Method::PATCH, ["tasks", id]) => {
                let record = validate_task(&ctx, &resource, body)?;
                if record.task.task_id.0 != *id {
                    return Err(DENY);
                }
                let accepted = Tasks(self.pool().clone())
                    .advance(
                        &ctx,
                        &record,
                        string(body, "event")?,
                        body["expected_version"].as_u64().ok_or(BAD)?,
                        body["valid"] == true,
                    )
                    .await
                    .map_err(map)?;
                Ok(json!({"accepted":accepted}))
            }
            _ => Err(Code::NOT_FOUND),
        }
    }
    async fn verify_hold(
        &self,
        ctx: &ExecutionContext,
        id: Uuid,
        body: &Value,
    ) -> Result<(), Code> {
        let mut tx = self.begin().await?;
        let matched:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM celestia.reservations WHERE reservation_id=$1 AND request_id=$2 AND key_id=$3 AND attempt_id=$4)")
 .bind(id).bind(parse(&ctx.request_id)?).bind(parse(&ctx.key_id)?).bind(uuid(body,"attempt_id")?).fetch_one(&mut *tx).await.map_err(|_|FAIL)?;
        tx.commit().await.map_err(|_| FAIL)?;
        matched.then_some(()).ok_or(DENY)
    }
}
