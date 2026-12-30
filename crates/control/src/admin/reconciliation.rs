//! Disposition metadata is separate from the immutable accounting evidence.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    assignee: Uuid,
    next_action: String,
    due_in_minutes: i32,
    confirm: bool,
    reason: String,
}
impl Session<'_> {
    pub(super) async fn pending(&self, page: Page) -> Result<Value> {
        self.require(Permission::Audit)?;
        let filter = page.filter.as_deref().unwrap_or("all");
        let limit = page.limit.unwrap_or(25);
        if !matches!(filter, "all" | "mine" | "overdue" | "unassigned")
            || !(1..=100).contains(&limit)
            || page.since.is_some()
            || page.until.is_some()
            || page.cursor.is_some()
        {
            return Err(INVALID);
        }
        let mut tx = self.scope.begin(&self.state.registry.pool).await?;
        let raw:String=sqlx::query_scalar(
            "WITH queue AS (
             SELECT r.reservation_id AS id,r.request_id,r.task_id,r.created_at,r.estimate::text,p.currency,
                v.assignee,v.due_at,v.next_action,coalesce(v.version,0) AS version,
                coalesce(v.due_at<=now(),false) AS overdue
             FROM celestia.reservations r JOIN celestia.price_versions p USING(org_id,project_id,rate_id)
             LEFT JOIN celestia.reconciliation_reviews v USING(org_id,project_id,reservation_id)
             WHERE r.state='pending'),
             matches AS (
             SELECT * FROM queue WHERE
                ($2::text='all' OR ($2='mine' AND assignee=$1) OR ($2='overdue' AND overdue)
                    OR ($2='unassigned' AND assignee IS NULL))
                AND ($3::uuid IS NULL OR (created_at,id)>(SELECT created_at,reservation_id
                      FROM celestia.reservations WHERE reservation_id=$3))
             ORDER BY created_at,id LIMIT $4)
             SELECT json_build_object(
               'counts', (SELECT json_build_object('all',count(*),'mine',count(*) FILTER (WHERE assignee=$1),
                  'overdue',count(*) FILTER (WHERE overdue),'unassigned',count(*) FILTER (WHERE assignee IS NULL)) FROM queue),
               'data',coalesce((SELECT json_agg(m ORDER BY created_at,id) FROM matches m),'[]'::json),
               'reviewers',coalesce((SELECT json_agg(json_build_object('id',u.user_id,'name',u.subject) ORDER BY u.subject)
                 FROM celestia.users u JOIN celestia.memberships m USING(org_id,user_id)
                 WHERE $5::boolean AND (m.is_owner OR EXISTS(
                     SELECT FROM celestia.role_bindings b WHERE b.user_id=u.user_id AND b.role='admin'))),'[]'::json))::text")
            .bind(self.actor).bind(filter).bind(page.after).bind(i64::from(limit)+1).bind(self.role==Role::Owner)
            .fetch_one(&mut *tx).await?;
        tx.commit().await?;
        let mut result: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        let rows = result["data"].as_array_mut().ok_or(INVALID)?;
        let next = if rows.len() > usize::from(limit) {
            rows.pop();
            rows.last().ok_or(INVALID)?["id"].clone()
        } else {
            Value::Null
        };
        result["next"] = next;
        Ok(result)
    }

    pub(super) async fn assign(&self, id: Uuid, input: &Value, expected: i64) -> Result<Value> {
        if !matches!(self.role, Role::Owner | Role::Admin) {
            return Err(DENIED);
        }
        let change: Assignment = serde_json::from_value(input.clone()).map_err(|_| INVALID)?;
        if !change.confirm
            || !(1..=43200).contains(&change.due_in_minutes)
            || !matches!(
                change.next_action.as_str(),
                "verify_usage" | "contact_provider" | "escalate"
            )
        {
            return Err(INVALID);
        }
        let mut tx = self.scope.begin(&self.state.registry.pool).await?;
        // Serialize with settlement and other editors before reading the latest version.
        sqlx::query_scalar::<_,Uuid>("SELECT reservation_id FROM celestia.reservations WHERE reservation_id=$1 AND state='pending' FOR UPDATE")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(MISSING)?;
        let old: Option<(Uuid, i64)> = sqlx::query_as(
            "SELECT assignee,version FROM celestia.reconciliation_reviews WHERE reservation_id=$1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if old.map_or(0, |(_, v)| v) != expected {
            return Err(STALE);
        }
        if self.role != Role::Owner
            && (change.assignee != self.actor || old.is_some_and(|(u, _)| u != self.actor))
        {
            return Err(DENIED);
        }
        let eligible:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM celestia.memberships m WHERE m.user_id=$1 AND
            (m.is_owner OR EXISTS(SELECT FROM celestia.role_bindings b WHERE b.user_id=m.user_id AND b.role='admin')))")
            .bind(change.assignee).fetch_one(&mut *tx).await?;
        if !eligible {
            return Err(INVALID);
        }
        let raw:String=sqlx::query_scalar(
            "INSERT INTO celestia.reconciliation_reviews AS r (org_id,project_id,reservation_id,assignee,due_at,next_action)
             VALUES ($1,$2,$3,$4,clock_timestamp()+make_interval(mins=>$5),$6)
             ON CONFLICT (org_id,project_id,reservation_id) DO UPDATE SET
             assignee=excluded.assignee,due_at=excluded.due_at,next_action=excluded.next_action,version=r.version+1
             RETURNING json_build_object('id',reservation_id,'assignee',assignee,'due_at',due_at,'next_action',next_action,'version',version)::text")
            .bind(self.scope.org).bind(self.scope.project).bind(id).bind(change.assignee).bind(change.due_in_minutes).bind(change.next_action)
            .fetch_one(&mut *tx).await?;
        sqlx::query("WITH audited AS (
             INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,reason,changes)
             VALUES($1,$2,$3,'reconciliation.assign',$4,$5,$6::jsonb) RETURNING id)
             INSERT INTO celestia.outbox(org_id,project_id,event_id,kind,payload)
             SELECT $1,$2,id,'reconciliation.assigned',jsonb_build_object('reservation_id',$4::uuid) FROM audited")
            .bind(self.scope.org).bind(self.scope.project).bind(self.actor).bind(id).bind(change.reason).bind(&raw)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        serde_json::from_str(&raw).map_err(|_| INVALID)
    }
}
