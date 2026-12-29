use super::*;
use gateway_control::quota::Ledger;
impl App {
    pub(super) async fn worker(&self) {
        loop {
            if self.tick().await.is_err() {
                eprintln!("maintenance lease unavailable")
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    async fn tick(&self) -> Result<(), Code> {
        let mut tx = self.begin().await?;
        let tenant = self.scope();
        let claim=sqlx::query("INSERT INTO celestia.job_leases AS l(org_id,project_id,job,node_id,generation,expires_at)
 VALUES ($1,$2,'recovery',$3,1,now()+interval '6 seconds')
 ON CONFLICT (org_id,project_id,job) DO UPDATE SET node_id=excluded.node_id,expires_at=excluded.expires_at,generation=l.generation+1
 WHERE l.node_id=excluded.node_id OR l.expires_at<=now()")
 .bind(tenant.org).bind(tenant.project).bind(&self.node).execute(&mut *tx).await.map_err(|_|FAIL)?;
        if claim.rows_affected() == 0 {
            return Ok(());
        }
        // Lease lock fences the batch. The durable local inbox deduplicates redelivery.
        sqlx::query("WITH batch AS (SELECT org_id,project_id,event_id FROM celestia.outbox WHERE sent_at IS NULL ORDER BY created_at LIMIT 256 FOR UPDATE SKIP LOCKED),
 deliver AS (INSERT INTO celestia.delivered_events(org_id,project_id,event_id) SELECT * FROM batch ON CONFLICT DO NOTHING)
 UPDATE celestia.outbox SET sent_at=now() WHERE event_id IN(SELECT event_id FROM batch)").execute(&mut *tx).await.map_err(|_|FAIL)?;
        sqlx::query("DELETE FROM celestia.service_receipts WHERE expires_at<now()")
            .execute(&mut *tx)
            .await
            .map_err(|_| FAIL)?;
        sqlx::query(
            "DELETE FROM celestia.rate_windows WHERE window_start<now()-interval '3 minutes'",
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| FAIL)?;
        tx.commit().await.map_err(|_| FAIL)?;
        // The recovery scanner and publisher each use compare-and-set at commit.
        Ledger {
            pool: self.pool().clone(),
            tenant,
        }
        .scan(now() as i64 - 30)
        .await
        .map_err(|_| FAIL)?;
        if let Some(env) = self
            .registry()
            .poll("llm-1", "", Duration::ZERO)
            .await
            .map_err(|_| FAIL)?
            && env.revision.expires_at <= now() + 120
        {
            self.registry()
                .publish(
                    tenant.org,
                    env.revision.payload,
                    env.revision.revision,
                    now(),
                )
                .await
                .map_err(|_| FAIL)?;
        }
        Ok(())
    }
}
