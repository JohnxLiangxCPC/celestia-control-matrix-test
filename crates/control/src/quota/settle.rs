use super::{Amount, Error, Ledger, ResultDb, Tx, lock_windows};
use gateway_contracts::TokenUsage;
use sqlx::Row;
use uuid::Uuid;

#[derive(Debug, PartialEq)]
pub enum Posting {
    Posted(Amount),
    Duplicate,
    Quarantined,
}

impl Ledger {
    async fn notify(&self, tx: &mut Tx, id: Uuid, kind: &str, event: Uuid) -> ResultDb<()> {
        sqlx::query(
            "INSERT INTO celestia.outbox(org_id,project_id,kind,payload)
            VALUES($1,$2,$3,jsonb_build_object('reservation_id',$4::uuid,'event_id',$5::uuid))",
        )
        .bind(self.tenant.org)
        .bind(self.tenant.project)
        .bind(kind)
        .bind(id)
        .bind(event)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn settle(&self, id: Uuid, event: Uuid, usage: &TokenUsage) -> ResultDb<Posting> {
        self.settle_tool(id, event, usage, None).await
    }

    pub async fn settle_tool(
        &self,
        id: Uuid,
        event: Uuid,
        usage: &TokenUsage,
        tool: Option<&str>,
    ) -> ResultDb<Posting> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let outcome = self.settle_in(&mut tx, id, event, usage, tool).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    async fn settle_in(
        &self,
        tx: &mut Tx,
        id: Uuid,
        event: Uuid,
        usage: &TokenUsage,
        tool: Option<&str>,
    ) -> ResultDb<Posting> {
        let tokens = [usage.input_uncached, usage.input_cached, usage.output];
        if tokens.iter().any(|&x| x > i64::MAX as u64) {
            return Err(Error::Invalid);
        }
        let row = sqlx::query(
            "SELECT state,windows,rate_id FROM celestia.reservations
            WHERE reservation_id=$1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Missing)?;
        let state: &str = row.try_get("state")?;
        if !matches!(state, "dispatched" | "pending" | "posted") {
            return Err(Error::Conflict);
        }
        let fee = if let Some(kind) = tool {
            sqlx::query_scalar::<_,String>("SELECT unit_price::text FROM celestia.hosted_tool_prices WHERE rate_id=$1 AND kind=$2").bind(row.try_get::<String,_>("rate_id")?).bind(kind).fetch_optional(&mut **tx).await?.ok_or(Error::Missing)?
        } else {
            "0".into()
        };
        let inserted = sqlx::query(
            "INSERT INTO celestia.usage_events
            (org_id,project_id,reservation_id,event_id,input_uncached,input_cached,output,hosted_tool,hosted_fee)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9::text::numeric) ON CONFLICT DO NOTHING",
        )
        .bind(self.tenant.org)
        .bind(self.tenant.project)
        .bind(id)
        .bind(event)
        .bind(tokens[0] as i64)
        .bind(tokens[1] as i64)
        .bind(tokens[2] as i64).bind(tool).bind(&fee)
        .execute(&mut **tx)
        .await?;
        if state == "posted" || inserted.rows_affected() == 0 {
            let identical:bool=sqlx::query_scalar("SELECT EXISTS(
                SELECT FROM celestia.usage_events u
                JOIN celestia.ledger_entries l ON l.entry_id=u.event_id AND l.reservation_id=u.reservation_id
                JOIN celestia.usage_events incoming ON incoming.event_id=$2 AND incoming.reservation_id=$1
                WHERE u.reservation_id=$1 AND l.reason IS NULL AND
                u.hosted_tool IS NOT DISTINCT FROM $6 AND incoming.hosted_tool IS NOT DISTINCT FROM $6
                AND u.hosted_fee=$7::text::numeric AND incoming.hosted_fee=$7::text::numeric AND
                (u.input_uncached,u.input_cached,u.output)=($3,$4,$5) AND
                (incoming.input_uncached,incoming.input_cached,incoming.output)=($3,$4,$5))")
                .bind(id).bind(event).bind(tokens[0] as i64).bind(tokens[1] as i64).bind(tokens[2] as i64).bind(tool).bind(&fee)
                .fetch_one(&mut **tx).await?;
            if !identical {
                self.notify(tx, id, "usage.conflict", event).await?;
            }
            return Ok(if identical {
                Posting::Duplicate
            } else {
                Posting::Quarantined
            });
        }
        lock_windows(tx, &row.try_get::<Vec<Uuid>, _>("windows")?).await?;
        let amount:String=sqlx::query_scalar("INSERT INTO celestia.ledger_entries
            (org_id,project_id,reservation_id,entry_id,amount,currency)
            SELECT r.org_id,r.project_id,r.reservation_id,u.event_id,
              p.input_price*u.input_uncached+p.cached_price*u.input_cached+p.output_price*u.output+u.hosted_fee,p.currency
            FROM celestia.reservations r JOIN celestia.price_versions p USING(org_id,project_id,rate_id)
            JOIN celestia.usage_events u USING(org_id,project_id,reservation_id)
            WHERE r.reservation_id=$1 AND u.event_id=$2 RETURNING amount::text")
            .bind(id).bind(event).fetch_one(&mut **tx).await?;
        let over: Vec<bool> = sqlx::query_scalar(
            "UPDATE celestia.budget_windows w
            SET held=held-r.estimate,spent=spent+$2::text::numeric
            FROM celestia.reservations r WHERE reservation_id=$1 AND window_id=ANY(r.windows)
            RETURNING w.spent>w.ceiling OR $2::text::numeric>r.estimate",
        )
        .bind(id)
        .bind(&amount)
        .fetch_all(&mut **tx)
        .await?;
        sqlx::query("UPDATE celestia.reservations SET state='posted' WHERE reservation_id=$1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        self.notify(tx, id, "usage.posted", event).await?;
        if over.contains(&true) {
            self.notify(tx, id, "usage.overrun", event).await?;
        }
        let amount = amount.parse().map_err(|_| Error::Invalid)?;
        Ok(Posting::Posted(amount))
    }

    /// Serialize the job transition and posting under one transaction. A late
    /// result must not charge a cancelled job or replace a prior tool call ID.
    pub async fn observe_background(
        &self,
        id: Uuid,
        next: &str,
        waiting: &[String],
        usage: Option<&TokenUsage>,
    ) -> ResultDb<()> {
        let active = match next {
            "queued" | "in_progress" if usage.is_none() => true,
            "completed" | "incomplete" if usage.is_some() => false,
            "failed" | "cancelled" => false,
            _ => return Err(Error::Invalid),
        };
        let mut tx = self.tenant.begin(&self.pool).await?;
        let (current, calls): (String, Vec<String>) = sqlx::query_as(
            "SELECT job_status,waiting FROM celestia.response_handles
             WHERE reservation_id=$1 AND job_status IS NOT NULL AND expires_at>now()
             FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Missing)?;
        match current.as_str() {
            "queued" => (),
            "in_progress" if next != "queued" => (),
            _ if current == next && calls == waiting => (),
            _ => return Err(Error::Conflict),
        }
        if let Some(usage) = usage {
            // The reservation ID is also the idempotent background usage event ID.
            if self.settle_in(&mut tx, id, id, usage, None).await? == Posting::Quarantined {
                // Keep the conflict notification, without applying the disputed transition.
                tx.commit().await?;
                return Err(Error::Conflict);
            }
        } else if !active {
            let changed = sqlx::query(
                "UPDATE celestia.reservations SET state='pending'
                 WHERE reservation_id=$1 AND state IN ('dispatched','pending')",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() != 1 {
                return Err(Error::Conflict);
            }
        }
        if current != next || calls != waiting {
            sqlx::query(
                "UPDATE celestia.response_handles SET job_status=$2,waiting=$3
                         WHERE reservation_id=$1",
            )
            .bind(id)
            .bind(next)
            .bind(waiting)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn adjust(
        &self,
        id: Uuid,
        entry: Uuid,
        actor: Uuid,
        amount: Amount,
        reason: &str,
    ) -> ResultDb<()> {
        if reason.trim().is_empty() || amount == Amount::ZERO {
            return Err(Error::Invalid);
        }
        let mut tx = self.tenant.begin(&self.pool).await?;
        let windows: Vec<Uuid> = sqlx::query_scalar(
            "SELECT windows FROM celestia.reservations
            WHERE reservation_id=$1 AND state='posted' FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Missing)?;
        lock_windows(&mut tx, &windows).await?;
        let inserted = sqlx::query(
            "INSERT INTO celestia.ledger_entries
            (org_id,project_id,reservation_id,entry_id,amount,currency,reason)
            SELECT org_id,project_id,reservation_id,$2,$3::text::numeric,currency,$4
            FROM celestia.ledger_entries WHERE reservation_id=$1 AND reason IS NULL
            ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(entry)
        .bind(amount.to_string())
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(Error::Conflict);
        }
        sqlx::query("UPDATE celestia.budget_windows SET spent=spent+$2::text::numeric WHERE window_id=ANY($1)")
            .bind(windows).bind(amount.to_string()).execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource)
            VALUES($1,$2,$3,'ledger.adjust',$4)",
        )
        .bind(self.tenant.org)
        .bind(self.tenant.project)
        .bind(actor)
        .bind(entry)
        .execute(&mut *tx)
        .await?;
        self.notify(&mut tx, id, "usage.adjusted", entry).await?;
        tx.commit().await?;
        Ok(())
    }
}
