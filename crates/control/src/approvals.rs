//! Scoped approval receipts. Consume inside the same transaction as the protected write.
use crate::store::Tenant;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub struct Approval<'a> {
    pub principal: Uuid,
    pub action: &'a str,
    pub arguments: &'a serde_json::Value,
}

impl Approval<'_> {
    fn digest(&self) -> Vec<u8> {
        Sha256::digest(self.arguments.to_string()).to_vec()
    }

    pub async fn grant(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        tenant: Tenant,
        approver: Uuid,
        ttl_secs: u32,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        if ttl_secs == 0 || ttl_secs > 300 || self.action.is_empty() {
            return Ok(None);
        }
        sqlx::query_scalar("INSERT INTO celestia.approvals(org_id,project_id,principal,approver,action,input_digest,expires_at)
            SELECT $1,$2,$3,$4,$5,$6,clock_timestamp()+$7::int*interval '1 second'
            FROM celestia.memberships WHERE user_id=$4 AND is_owner RETURNING id")
            .bind(tenant.org).bind(tenant.project).bind(self.principal).bind(approver)
            .bind(self.action).bind(self.digest()).bind(ttl_secs as i32).fetch_optional(&mut **tx).await
    }

    pub async fn consume(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        receipt: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE celestia.approvals SET consumed_at=clock_timestamp()
            WHERE id=$1 AND principal=$2 AND action=$3 AND input_digest=$4 AND consumed_at IS NULL
            AND expires_at>clock_timestamp()",
        )
        .bind(receipt)
        .bind(self.principal)
        .bind(self.action)
        .bind(self.digest())
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
