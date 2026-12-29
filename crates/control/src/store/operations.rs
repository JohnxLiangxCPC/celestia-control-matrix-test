use super::Tenant;
use gateway_contracts::{ErrorCode, ExecutionContext, GatewayError, OperationOutcome};
use gateway_runtime::ports::{OperationJournal, Registration, Result};
use sqlx::PgPool;
use uuid::Uuid;

pub struct Journal(pub PgPool);

fn error(code: ErrorCode) -> GatewayError {
    GatewayError {
        code,
        message: "operation unavailable".into(),
        request_id: String::new(),
        retryable: false,
    }
}
fn db(_: sqlx::Error) -> GatewayError {
    error(ErrorCode::Unavailable)
}
fn ids(ctx: &ExecutionContext, id: &str) -> Result<(Tenant, Uuid, Uuid)> {
    let parse = |s: &str| Uuid::parse_str(s).map_err(|_| error(ErrorCode::InvalidContent));
    Ok((
        Tenant {
            org: parse(&ctx.scope.org_id)?,
            project: parse(&ctx.scope.project_id)?,
        },
        parse(&ctx.principal_id)?,
        parse(id)?,
    ))
}

impl OperationJournal for Journal {
    async fn claim(
        &self,
        ctx: &ExecutionContext,
        id: &str,
        tool: &str,
        digest: &str,
        effect: &str,
    ) -> Result<Registration> {
        let (tenant, principal, id) = ids(ctx, id)?;
        let mut tx = tenant.begin(&self.0).await.map_err(db)?;
        let inserted = sqlx::query(
            "INSERT INTO celestia.operations
            (org_id,project_id,operation_id,principal_id,tool,input_digest,effect,outcome)
            VALUES($1,$2,$3,$4,$5,$6,$7,'dispatched') ON CONFLICT DO NOTHING",
        )
        .bind(tenant.org)
        .bind(tenant.project)
        .bind(id)
        .bind(principal)
        .bind(tool)
        .bind(digest)
        .bind(effect)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let result = if inserted.rows_affected() == 1 {
            Registration::Registered
        } else {
            let outcome:Option<String>=sqlx::query_scalar("SELECT outcome FROM celestia.operations
                WHERE operation_id=$1 AND principal_id=$2 AND tool=$3 AND input_digest=$4 AND effect=$5")
                .bind(id).bind(principal).bind(tool).bind(digest).bind(effect)
                .fetch_optional(&mut *tx).await.map_err(db)?;
            Registration::Existing(match outcome.as_deref() {
                Some("succeeded") => OperationOutcome::Succeeded,
                Some("failed") => OperationOutcome::Failed,
                Some("dispatched" | "unknown") => OperationOutcome::Unknown,
                _ => return Err(error(ErrorCode::Conflict)),
            })
        };
        tx.commit().await.map_err(db)?;
        Ok(result)
    }

    async fn finish(
        &self,
        ctx: &ExecutionContext,
        id: &str,
        outcome: OperationOutcome,
    ) -> Result<()> {
        let (tenant, principal, id) = ids(ctx, id)?;
        let value = match outcome {
            OperationOutcome::Succeeded => "succeeded",
            OperationOutcome::Failed => "failed",
            OperationOutcome::Unknown => "unknown",
            _ => return Err(error(ErrorCode::Conflict)),
        };
        let mut tx = tenant.begin(&self.0).await.map_err(db)?;
        let result = sqlx::query(
            "UPDATE celestia.operations SET outcome=$3,version=version+1
            WHERE operation_id=$1 AND principal_id=$2 AND outcome='dispatched'",
        )
        .bind(id)
        .bind(principal)
        .bind(value)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if result.rows_affected() != 1 {
            return Err(error(ErrorCode::Conflict));
        }
        tx.commit().await.map_err(db)
    }
}
