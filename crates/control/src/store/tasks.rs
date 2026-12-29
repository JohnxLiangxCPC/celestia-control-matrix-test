use super::Tenant;
use gateway_contracts::{ErrorCode, GatewayError};
use gateway_runtime::ports::{
    Creation, ExecutionContext, Record, Result, TaskId, TaskJournal, TaskProjection,
    UpstreamTaskId, V1,
};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

pub struct Tasks(pub PgPool);

fn error(code: ErrorCode) -> GatewayError {
    GatewayError {
        code,
        message: "task unavailable".into(),
        request_id: String::new(),
        retryable: false,
    }
}
fn db(_: sqlx::Error) -> GatewayError {
    error(ErrorCode::Unavailable)
}
fn uuid(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| error(ErrorCode::InvalidContent))
}
fn scope(ctx: &ExecutionContext) -> Result<Tenant> {
    Ok(Tenant {
        org: uuid(&ctx.scope.org_id)?,
        project: uuid(&ctx.scope.project_id)?,
    })
}

fn decode(ctx: &ExecutionContext, row: PgRow) -> Result<Record> {
    let state: String = row.try_get("state").map_err(db)?;
    let native: Option<String> = row.try_get("result").map_err(db)?;
    Ok(Record {
        task: TaskProjection {
            schema_version: V1,
            scope: ctx.scope.clone(),
            task_id: TaskId(row.try_get::<Uuid, _>("task_id").map_err(db)?.to_string()),
            upstream_id: row
                .try_get::<Option<String>, _>("external_id")
                .map_err(db)?
                .map(UpstreamTaskId),
            agent_id: row.try_get("agent_id").map_err(db)?,
            version: row.try_get::<i64, _>("version").map_err(db)? as u64,
            state: serde_json::from_value(serde_json::Value::String(state))
                .map_err(|_| error(ErrorCode::Unavailable))?,
        },
        backend: row.try_get("backend").map_err(db)?,
        remote_context: row.try_get("context_id").map_err(db)?,
        native: native
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|_| error(ErrorCode::Unavailable))?,
    })
}

impl Tasks {
    pub async fn admit(
        &self,
        ctx: &ExecutionContext,
        c: Creation<'_>,
        concurrency: Option<i64>,
    ) -> Result<Option<Record>> {
        let tenant = scope(ctx)?;
        let actor = uuid(&ctx.principal_id)?;
        let id = uuid(&c.record.task.task_id.0)?;
        let mut tx = tenant.begin(&self.0).await.map_err(db)?;
        if let Some(limit) = concurrency {
            // Serialize admission across controls. A replay never needs another slot.
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(format!("{}:{}:{}", tenant.org, tenant.project, actor))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            let full: bool = sqlx::query_scalar(
                "SELECT count(*) FILTER (WHERE state NOT IN ('completed','failed','canceled')
                 AND deadline>now()) >= $2 AND count(*) FILTER (WHERE request_key=$3)=0
                 FROM celestia.tasks WHERE principal_id=$1",
            )
            .bind(actor)
            .bind(limit)
            .bind(c.idempotency_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if full {
                return Err(error(ErrorCode::RateLimited));
            }
        }
        let inserted=sqlx::query("INSERT INTO celestia.tasks
            (org_id,project_id,task_id,principal_id,parent_task_id,agent_id,backend,request_key,input_digest,state,deadline,origin_key)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'submitted',to_timestamp($10::bigint),$11)
            ON CONFLICT (org_id,project_id,principal_id,request_key) DO NOTHING")
            .bind(tenant.org).bind(tenant.project).bind(id).bind(actor)
            .bind(ctx.task_id.as_ref().map(|t|uuid(&t.0)).transpose()?)
            .bind(&c.record.task.agent_id).bind(&c.record.backend).bind(c.idempotency_key).bind(c.digest).bind(c.deadline).bind(concurrency.map(|_| uuid(&ctx.key_id)).transpose()?)
            .execute(&mut *tx).await.map_err(db)?;
        if inserted.rows_affected() == 0 {
            let row = sqlx::query(
                "SELECT *,native_result::text AS result FROM celestia.tasks
                WHERE principal_id=$1 AND request_key=$2 AND input_digest=$3",
            )
            .bind(actor)
            .bind(c.idempotency_key)
            .bind(c.digest)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .ok_or_else(|| error(ErrorCode::Conflict))?;
            return decode(ctx, row).map(Some);
        }
        sqlx::query(
            "INSERT INTO celestia.outbox(org_id,project_id,kind,payload)
            VALUES ($1,$2,'task.created',jsonb_build_object('task_id',$3::uuid))",
        )
        .bind(tenant.org)
        .bind(tenant.project)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(None)
    }
}

impl TaskJournal for Tasks {
    async fn create(&self, ctx: &ExecutionContext, c: Creation<'_>) -> Result<Option<Record>> {
        self.admit(ctx, c, None).await
    }
    async fn load(&self, ctx: &ExecutionContext, id: &TaskId) -> Result<Record> {
        let mut tx = scope(ctx)?.begin(&self.0).await.map_err(db)?;
        let row = sqlx::query(
            "SELECT *,native_result::text AS result FROM celestia.tasks
            WHERE principal_id=$1 AND task_id=$2",
        )
        .bind(uuid(&ctx.principal_id)?)
        .bind(uuid(&id.0)?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or_else(|| error(ErrorCode::NotFound))?;
        tx.commit().await.map_err(db)?;
        decode(ctx, row)
    }
    async fn advance(
        &self,
        ctx: &ExecutionContext,
        record: &Record,
        event: &str,
        expected: u64,
        valid: bool,
    ) -> Result<bool> {
        let tenant = scope(ctx)?;
        let actor = uuid(&ctx.principal_id)?;
        let task = &record.task;
        let id = uuid(&task.task_id.0)?;
        let mut tx = tenant.begin(&self.0).await.map_err(db)?;
        let (current,state): (i64,String) = sqlx::query_as(
            "SELECT version,state FROM celestia.tasks WHERE task_id=$1 AND principal_id=$2 FOR UPDATE",
        )
        .bind(id)
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or_else(|| error(ErrorCode::NotFound))?;
        let accept = valid
            && current as u64 == expected
            && !matches!(state.as_str(), "completed" | "failed" | "canceled");
        let inserted=sqlx::query("INSERT INTO celestia.task_events(org_id,project_id,task_id,event_id,expected_version,accepted)
            VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
            .bind(tenant.org).bind(tenant.project).bind(id).bind(event).bind(expected as i64).bind(accept)
            .execute(&mut *tx).await.map_err(db)?;
        if inserted.rows_affected() == 0 {
            return Ok(false);
        }
        if accept {
            let state =
                serde_json::to_value(&task.state).map_err(|_| error(ErrorCode::InvalidContent))?;
            sqlx::query(
                "UPDATE celestia.tasks SET state=$2,version=version+1,
                external_id=$3,context_id=$4,native_result=$5::text::jsonb WHERE task_id=$1",
            )
            .bind(id)
            .bind(state.as_str())
            .bind(task.upstream_id.as_ref().map(|v| &v.0))
            .bind(&record.remote_context)
            .bind(record.native.as_ref().map(|v| v.to_string()))
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        } else {
            sqlx::query(
                "INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource)
                VALUES ($1,$2,$3,'task.stale',$4)",
            )
            .bind(tenant.org)
            .bind(tenant.project)
            .bind(actor)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(accept)
    }
}

impl Tasks {
    pub async fn trace(&self, ctx: &ExecutionContext, action: &str, outcome: &str) -> Result<()> {
        let tenant = scope(ctx)?;
        let id = ctx
            .task_id
            .as_ref()
            .ok_or_else(|| error(ErrorCode::InvalidContent))?;
        let mut tx = tenant.begin(&self.0).await.map_err(db)?;
        let row = sqlx::query(
            "INSERT INTO celestia.task_traces
            (org_id,project_id,task_id,trace_id,request_id,principal_id,agent_id,action,outcome)
            SELECT org_id,project_id,task_id,$3,$4,principal_id,agent_id,$5,$6 FROM celestia.tasks
            WHERE task_id=$1 AND principal_id=$2",
        )
        .bind(uuid(&id.0)?)
        .bind(uuid(&ctx.principal_id)?)
        .bind(&ctx.trace_id)
        .bind(uuid(&ctx.request_id)?)
        .bind(action)
        .bind(outcome)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if row.rows_affected() != 1 {
            return Err(error(ErrorCode::NotFound));
        }
        tx.commit().await.map_err(db)
    }
}
