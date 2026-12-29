//! Registry operations for trusted control-plane callers and authenticated nodes.
use crate::store::Tenant;
use gateway_contracts::registry::{Acknowledgement, Draft, Envelope};
use gateway_runtime::snapshot::Inventory;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::time::{Duration, Instant, sleep_until};
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Db(sqlx::Error),
    Invalid(&'static str),
    Conflict,
    Forbidden,
    Missing,
}

impl From<sqlx::Error> for Error {
    fn from(value: sqlx::Error) -> Self {
        Self::Db(value)
    }
}
type Result<T> = std::result::Result<T, Error>;

pub struct Registry {
    pub pool: PgPool,
    pub tenant: Tenant,
    pub inventory: Inventory,
}

fn decode(data: String) -> Result<Envelope> {
    serde_json::from_str(&data).map_err(|_| Error::Invalid("invalid stored envelope"))
}

impl Registry {
    pub async fn publish(
        &self,
        actor: Uuid,
        draft: Draft,
        expected: u64,
        now: u64,
    ) -> Result<Envelope> {
        self.publish_audited(actor, draft, expected, now, "internal publication", None)
            .await
    }

    pub(crate) async fn publish_audited(
        &self,
        actor: Uuid,
        draft: Draft,
        expected: u64,
        now: u64,
        reason: &str,
        source: Option<i64>,
    ) -> Result<Envelope> {
        if draft.scope.org_id != self.tenant.org.to_string()
            || draft.scope.project_id != self.tenant.project.to_string()
        {
            return Err(Error::Forbidden);
        }
        let next = expected.checked_add(1).ok_or(Error::Conflict)?;
        let envelope = super::compile(draft, &self.inventory, next, now).map_err(Error::Invalid)?;
        let mut tx = self.tenant.begin(&self.pool).await?;
        let owner: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM celestia.memberships WHERE user_id=$1 AND is_owner)",
        )
        .bind(actor)
        .fetch_one(&mut *tx)
        .await?;
        if !owner {
            return Err(Error::Forbidden);
        }
        let latest: i64 =
            sqlx::query_scalar("SELECT coalesce(max(revision),0) FROM celestia.revisions")
                .fetch_one(&mut *tx)
                .await?;
        if latest as u64 != expected {
            return Err(Error::Conflict);
        }
        let org = self.tenant.org;
        let project = self.tenant.project;
        let inserted = sqlx::query(
            "INSERT INTO celestia.revisions(org_id,project_id,revision,digest,envelope)
            VALUES ($1,$2,$3,$4,$5::text::jsonb) ON CONFLICT DO NOTHING",
        )
        .bind(org)
        .bind(project)
        .bind(next as i64)
        .bind(&envelope.digest)
        .bind(serde_json::to_string(&envelope).map_err(|_| Error::Invalid("serialization"))?)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(Error::Conflict);
        }
        let event = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,reason,changes)
            VALUES ($1,$2,$3,$5,$4,$6,jsonb_build_object('revision',$7::bigint,'source',$8::bigint))",
        )
        .bind(org)
        .bind(project)
        .bind(actor)
        .bind(event)
        .bind(if source.is_some(){"revision.rollback"}else{"revision.publish"})
        .bind(reason)
        .bind(next as i64)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO celestia.outbox(org_id,project_id,event_id,kind,payload)
            VALUES ($1,$2,$3,'revision.publish',jsonb_build_object('revision',$4::bigint))",
        )
        .bind(org)
        .bind(project)
        .bind(event)
        .bind(next as i64)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(envelope)
    }

    async fn load(&self, tx: &mut Transaction<'_, Postgres>, rev: i64) -> Result<Envelope> {
        let raw: String =
            sqlx::query_scalar("SELECT envelope::text FROM celestia.revisions WHERE revision=$1")
                .bind(rev)
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(Error::Missing)?;
        decode(raw)
    }

    pub async fn rollback(
        &self,
        actor: Uuid,
        source: i64,
        expected: u64,
        now: u64,
    ) -> Result<Envelope> {
        self.rollback_audited(actor, source, expected, now, "internal rollback")
            .await
    }

    pub(crate) async fn rollback_audited(
        &self,
        actor: Uuid,
        source: i64,
        expected: u64,
        now: u64,
        reason: &str,
    ) -> Result<Envelope> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let old = self.load(&mut tx, source).await?;
        tx.commit().await?;
        self.publish_audited(
            actor,
            old.revision.payload,
            expected,
            now,
            reason,
            Some(source),
        )
        .await
    }

    /// Hold no pool connection while waiting for a new ETag.
    pub async fn poll(&self, node: &str, etag: &str, wait: Duration) -> Result<Option<Envelope>> {
        let deadline = Instant::now() + wait.min(Duration::from_secs(30));
        loop {
            let mut tx = self.tenant.begin(&self.pool).await?;
            let current: Option<String> = sqlx::query_scalar(
                "SELECT envelope::text FROM celestia.revisions
                ORDER BY revision DESC LIMIT 1",
            )
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            if let Some(raw) = current {
                let envelope = decode(raw)?;
                if !envelope.revision.payload.nodes.contains(node) {
                    return Err(Error::Forbidden);
                }
                if envelope.digest != etag {
                    return Ok(Some(envelope));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            sleep_until(deadline.min(Instant::now() + Duration::from_millis(100))).await;
        }
    }

    pub async fn acknowledge(&self, authenticated_node: &str, ack: &Acknowledgement) -> Result<()> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let version = i64::try_from(ack.revision).map_err(|_| Error::Missing)?;
        let envelope = self.load(&mut tx, version).await?;
        if authenticated_node != ack.node_id
            || !envelope.revision.payload.nodes.contains(authenticated_node)
        {
            return Err(Error::Forbidden);
        }
        let accepted = ack.accepted && envelope.digest == ack.digest;
        sqlx::query("INSERT INTO celestia.node_acks(org_id,project_id,revision,node_id,digest,accepted,reason)
            VALUES ($1,$2,$3,$4,$5,$6,$7)
            ON CONFLICT (org_id,project_id,revision,node_id)
            DO UPDATE SET digest=EXCLUDED.digest, accepted=EXCLUDED.accepted, reason=EXCLUDED.reason")
            .bind(self.tenant.org).bind(self.tenant.project).bind(version).bind(authenticated_node)
            .bind(&ack.digest).bind(accepted).bind(&ack.reason).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn applied(&self, version: i64) -> Result<bool> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let envelope = self.load(&mut tx, version).await?;
        let nodes: Vec<String> = sqlx::query_scalar(
            "SELECT node_id FROM celestia.node_acks
            WHERE revision=$1 AND digest=$2 AND accepted",
        )
        .bind(version)
        .bind(envelope.digest)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(envelope
            .revision
            .payload
            .nodes
            .iter()
            .all(|id| nodes.contains(id)))
    }
}
