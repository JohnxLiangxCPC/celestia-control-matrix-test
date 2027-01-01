use super::{Amount, Error, Ledger, ResultDb, Tx, lock_windows};
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone)]
pub struct Hold {
    pub attempt: Uuid,
    pub request: Uuid,
    pub key: Option<Uuid>,
    pub task: Option<Uuid>,
    pub rate: String,
    pub estimate: Amount,
}

impl Ledger {
    async fn existing(tx: &mut Tx, h: &Hold) -> ResultDb<Option<Uuid>> {
        let row=sqlx::query("SELECT reservation_id, request_id=$2 AND key_id IS NOT DISTINCT FROM $3
            AND task_id IS NOT DISTINCT FROM $4 AND rate_id=$5 AND estimate=$6::text::numeric AS identical
            FROM celestia.reservations WHERE attempt_id=$1")
            .bind(h.attempt).bind(h.request).bind(h.key).bind(h.task).bind(&h.rate)
            .bind(h.estimate.to_string()).fetch_optional(&mut **tx).await?;
        if let Some(r) = row {
            if !r.try_get::<bool, _>("identical")? {
                return Err(Error::Conflict);
            }
            return Ok(Some(r.try_get("reservation_id")?));
        }
        Ok(None)
    }

    pub async fn reserve(&self, h: &Hold, at_unix: i64) -> ResultDb<Uuid> {
        self.reserve_model(h, at_unix, 0).await
    }
    pub async fn reserve_model(
        &self,
        h: &Hold,
        at_unix: i64,
        token_ceiling: i64,
    ) -> ResultDb<Uuid> {
        if h.estimate <= Amount::ZERO || token_ceiling < 0 {
            return Err(Error::Invalid);
        }
        let mut tx = self.tenant.begin(&self.pool).await?;
        // Serialize only identical attempt IDs before checking for a replay.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("{}:{}", self.tenant.project, h.attempt))
            .execute(&mut *tx)
            .await?;
        if let Some(id) = Self::existing(&mut tx, h).await? {
            tx.commit().await?;
            return Ok(id);
        }
        // Use one shared counter and spending window across rotations. A rejected
        // reservation also rolls back its minute allocation.
        let mut subject = h.key;
        let mut required_window: Option<Uuid> = None;
        if let Some(key)=h.key && let Some(row)=sqlx::query(
            "SELECT coalesce(parent_key,key_id) AS root,budget_window,rpm IS NOT NULL OR tpm IS NOT NULL AS limited,
             paused OR revoked_at IS NOT NULL OR expires_at<=to_timestamp($2::bigint)
             OR (team_id IS NOT NULL AND NOT EXISTS(SELECT FROM celestia.team_projects t WHERE t.team_id=k.team_id AND k.principal=ANY(t.members))) AS blocked
             FROM celestia.api_keys k WHERE key_id=$1")
             .bind(key).bind(at_unix).fetch_optional(&mut *tx).await? {
            if row.try_get::<bool,_>("blocked")?{return Err(Error::Exhausted)}
            subject=Some(row.try_get("root")?);
            required_window=row.try_get("budget_window")?;
            if row.try_get::<bool,_>("limited")?{
                let updated=sqlx::query("UPDATE celestia.api_keys SET minute=$2,
                    requests=CASE WHEN minute=$2 THEN requests+1 ELSE 1 END,
                    tokens=CASE WHEN minute=$2 THEN tokens+$3 ELSE $3 END
                    WHERE key_id=$1 AND (minute IS NULL OR minute<=$2)
                      AND (rpm IS NULL OR minute IS DISTINCT FROM $2 OR requests<rpm)
                      AND (tpm IS NULL OR ($3>0 AND (CASE WHEN minute=$2 THEN tokens ELSE 0 END)+$3<=tpm))")
                    .bind(subject).bind(at_unix.div_euclid(60)).bind(token_ceiling).execute(&mut *tx).await?;
                if updated.rows_affected()!=1{return Err(Error::RateLimited)}
            }
        }
        let windows:Vec<Uuid>=sqlx::query_scalar("SELECT w.window_id FROM celestia.budget_windows w
            JOIN celestia.price_versions p ON p.currency=w.currency AND p.rate_id=$1
            WHERE to_timestamp($2::bigint)>=p.effective_from AND to_timestamp($2::bigint)<p.effective_until
              AND to_timestamp($2::bigint)>=w.starts_at AND to_timestamp($2::bigint)<w.ends_at
              AND (w.rank<2 OR (w.rank=2 AND w.subject_id=$3) OR (w.rank=3 AND w.subject_id=$4))
            ORDER BY w.rank,w.window_id FOR UPDATE OF w")
            .bind(&h.rate).bind(at_unix).bind(subject).bind(h.task).fetch_all(&mut *tx).await?;
        if required_window.is_some_and(|w| !windows.contains(&w)) {
            return Err(Error::Exhausted);
        }
        if windows.len() < 2 {
            return Err(Error::Missing);
        }
        let required: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM celestia.budget_windows
            WHERE window_id=ANY($1) AND rank<2",
        )
        .bind(&windows)
        .fetch_one(&mut *tx)
        .await?;
        if required != 2 {
            return Err(Error::Missing);
        }
        let changed = sqlx::query(
            "UPDATE celestia.budget_windows SET held=held+$2::text::numeric
            WHERE window_id=ANY($1) AND spent+held+$2::text::numeric<=ceiling",
        )
        .bind(&windows)
        .bind(h.estimate.to_string())
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != windows.len() as u64 {
            return Err(Error::Exhausted);
        }
        let id = sqlx::query_scalar(
            "INSERT INTO celestia.reservations
            (org_id,project_id,attempt_id,request_id,key_id,task_id,rate_id,estimate,windows,state)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8::text::numeric,$9,'held') RETURNING reservation_id",
        )
        .bind(self.tenant.org)
        .bind(self.tenant.project)
        .bind(h.attempt)
        .bind(h.request)
        .bind(h.key)
        .bind(h.task)
        .bind(&h.rate)
        .bind(h.estimate.to_string())
        .bind(windows)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Only the winner may start an upstream call.
    pub async fn dispatch(&self, id: Uuid) -> ResultDb<bool> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let changed = sqlx::query(
            "UPDATE celestia.reservations SET state='dispatched'
            WHERE reservation_id=$1 AND state='held'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(changed.rows_affected() == 1)
    }

    pub async fn release(&self, id: Uuid) -> ResultDb<()> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let row = sqlx::query(
            "SELECT state,windows FROM celestia.reservations WHERE reservation_id=$1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Missing)?;
        match row.try_get::<&str, _>("state")? {
            "released" => return Ok(()),
            "held" => (),
            _ => return Err(Error::Conflict),
        }
        lock_windows(&mut tx, row.try_get::<Vec<Uuid>, _>("windows")?.as_slice()).await?;
        sqlx::query(
            "UPDATE celestia.budget_windows SET held=held-r.estimate FROM celestia.reservations r
            WHERE r.reservation_id=$1 AND window_id=ANY(r.windows)",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE celestia.reservations SET state='released' WHERE reservation_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Recover abandoned holds. The compare-and-set in dispatch prevents a late send
    /// after release. Dispatched attempts retain funds until evidence arrives.
    pub async fn scan(&self, before_unix: i64) -> ResultDb<Vec<Uuid>> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let stale: Vec<Uuid> = sqlx::query_scalar(
            "SELECT reservation_id FROM celestia.reservations
            WHERE created_at<to_timestamp($1::bigint) AND state='held' ORDER BY reservation_id",
        )
        .bind(before_unix)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE celestia.reservations SET state='pending'
            WHERE created_at<to_timestamp($1::bigint) AND state='dispatched'",
        )
        .bind(before_unix)
        .execute(&mut *tx)
        .await?;
        let pending = sqlx::query_scalar(
            "SELECT reservation_id FROM celestia.reservations WHERE state='pending'",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        for id in stale {
            match self.release(id).await {
                Ok(()) | Err(Error::Conflict) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(pending)
    }
}

impl Ledger {
    /// Mark a specific delivered attempt uncertain without releasing its hold.
    pub async fn uncertain(&self, id: Uuid) -> ResultDb<()> {
        let mut tx = self.tenant.begin(&self.pool).await?;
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
        tx.commit().await?;
        Ok(())
    }
}

impl Ledger {
    pub async fn upper_bound(
        &self,
        rate: &str,
        provider: &str,
        model: &str,
        input: u32,
        output: u32,
    ) -> ResultDb<Amount> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let raw: String = sqlx::query_scalar(
            "SELECT (greatest(input_price,cached_price)*$4::bigint+output_price*$5::bigint)::text
            FROM celestia.price_versions WHERE rate_id=$1 AND provider=$2 AND model=$3",
        )
        .bind(rate)
        .bind(provider)
        .bind(model)
        .bind(i64::from(input))
        .bind(i64::from(output))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Missing)?;
        tx.commit().await?;
        raw.parse().map_err(|_| Error::Invalid)
    }
}

/// A compatible route and the ceilings that will be enforced on its wire request.
#[derive(Clone, Copy)]
pub struct QuoteRequest<'a> {
    pub target: &'a gateway_contracts::registry::Target,
    pub input: u32,
    pub output: u32,
}

impl Ledger {
    /// Price all authorized candidates in one tenant snapshot. Retain input order for
    /// weighted selection. A missing or mismatched price makes only that route ineligible.
    pub async fn quote_routes<'a>(
        &self,
        candidates: &[QuoteRequest<'a>],
        currency: Option<&str>,
        now: i64,
        tool: Option<&str>,
    ) -> ResultDb<Vec<(&'a gateway_contracts::registry::Target, Amount)>> {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<_> = candidates
            .iter()
            .map(|c| c.target.rate_id.as_str())
            .collect();
        let mut tx = self.tenant.begin(&self.pool).await?;
        let rows = sqlx::query(
            "SELECT p.rate_id,p.provider,p.model,
                    greatest(p.input_price,p.cached_price)::text AS input,
                    p.output_price::text AS output,coalesce(h.unit_price,0)::text AS fee
             FROM celestia.price_versions p
             LEFT JOIN celestia.hosted_tool_prices h
               ON (h.org_id,h.project_id,h.rate_id)=(p.org_id,p.project_id,p.rate_id) AND h.kind=$4
             WHERE p.rate_id=ANY($1) AND ($2::text IS NULL OR p.currency=$2)
               AND p.effective_from<=to_timestamp($3::bigint) AND p.effective_until>to_timestamp($3::bigint)
               AND ($4::text IS NULL OR h.kind IS NOT NULL)",
        )
        .bind(ids)
        .bind(currency)
        .bind(now)
        .bind(tool)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut prices = std::collections::HashMap::with_capacity(rows.len());
        for row in &rows {
            prices.insert(row.try_get::<&str, _>("rate_id")?, row);
        }
        let mut quotes = Vec::with_capacity(candidates.len());
        for c in candidates {
            let t = c.target;
            let Some(row) = prices.get(t.rate_id.as_str()) else {
                continue;
            };
            if row.try_get::<&str, _>("provider")? != t.provider
                || row.try_get::<&str, _>("model")? != t.model
            {
                continue;
            }
            let price = |name: &str| -> ResultDb<Amount> {
                row.try_get::<&str, _>(name)?
                    .parse()
                    .map_err(|_| Error::Invalid)
            };
            let input = price("input")?
                .checked_mul(u64::from(c.input))
                .ok_or(Error::Invalid)?;
            let output = price("output")?
                .checked_mul(u64::from(c.output))
                .ok_or(Error::Invalid)?;
            let fee = price("fee")?;
            let amount = input
                .checked_add(output)
                .and_then(|v| v.checked_add(fee))
                .ok_or(Error::Invalid)?;
            quotes.push((t, amount));
        }
        Ok(quotes)
    }

    /// Quotes compare only prices effective at the same instant in one currency.
    /// The reservation transaction independently checks the selected price version.
    pub async fn active_bound(
        &self,
        target: &gateway_contracts::registry::Target,
        currency: &str,
        now: i64,
        input: u32,
        output: u32,
    ) -> ResultDb<Option<Amount>> {
        Ok(self
            .quote_routes(
                &[QuoteRequest {
                    target,
                    input,
                    output,
                }],
                Some(currency),
                now,
                None,
            )
            .await?
            .first()
            .map(|(_, price)| *price))
    }
}

impl Ledger {
    pub async fn tool_price(&self, rate: &str, kind: &str) -> ResultDb<Option<Amount>> {
        let mut tx = self.tenant.begin(&self.pool).await?;
        let raw: Option<String> = sqlx::query_scalar(
            "SELECT unit_price::text FROM celestia.hosted_tool_prices WHERE rate_id=$1 AND kind=$2",
        )
        .bind(rate)
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        raw.map(|v| v.parse().map_err(|_| Error::Invalid))
            .transpose()
    }
}
