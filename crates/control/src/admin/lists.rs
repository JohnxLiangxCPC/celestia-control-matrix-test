use super::*;
use Permission::*;

impl Session<'_> {
    pub(super) async fn list(&self, path: &[&str], page: Page) -> Result<Value> {
        if path == ["reconciliations"] {
            return self.pending(page).await;
        }
        let now = jsonwebtoken::get_current_timestamp() as i64;
        let until = page.until.unwrap_or(now + 1);
        let since = page.since.unwrap_or(until.saturating_sub(30 * 86400));
        let limit = page.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) || since >= until || until.saturating_sub(since) > 90 * 86400
        {
            return Err(INVALID);
        }
        let cursor = page.cursor.unwrap_or(0);
        let mut tx = self.scope.begin(&self.state.registry.pool).await?;
        let kind = path.first().ok_or(MISSING)?;
        let mut by_id = None;
        let query = match path {
            ["session"] => {
                let allowed: Vec<_> = [
                    Members, Keys, Drafts, Publish, Budgets, Audit, Use, OwnTasks, Approve,
                ]
                .into_iter()
                .filter(|p| self.role.permits(*p))
                .map(|p| format!("{p:?}"))
                .collect();
                let project: String =
                    sqlx::query_scalar("SELECT name FROM celestia.projects WHERE project_id=$1")
                        .bind(self.scope.project)
                        .fetch_one(&mut *tx)
                        .await?;
                tx.commit().await?;
                return Ok(
                    json!({"actor":self.actor.to_string(),"role":format!("{:?}",self.role),"permissions":allowed,"name":project}),
                );
            }
            ["inventory"] => {
                self.require(Publish)?;
                let inventory = &self.state.registry.inventory;
                let adapters: std::collections::BTreeSet<_> = inventory
                    .nodes
                    .values()
                    .flat_map(|node| node.adapters.iter())
                    .collect();
                return Ok(
                    json!({"data":inventory.rates.iter().map(|(provider,model,rate_id)|json!({"provider":provider,"model":model,"rate_id":rate_id})).collect::<Vec<_>>(),
                    "nodes":inventory.nodes.keys().collect::<Vec<_>>(),"adapters":adapters,"references":inventory.secrets}),
                );
            }
            ["current"] => {
                self.require(Drafts)?;
                let row: Option<(i64,String)> = sqlx::query_as("SELECT revision,(envelope->'revision'->'payload')::text FROM celestia.revisions ORDER BY revision DESC LIMIT 1")
                    .fetch_optional(&mut *tx).await?;
                tx.commit().await?;
                let (revision, raw) = row.unwrap_or((0, "{}".into()));
                let draft: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
                return Ok(json!({"revision":revision,"draft":draft}));
            }
            ["traces"] => {
                self.require(Audit)?;
                "SELECT request_id AS id,trace_id,task_id,action,outcome,created_at FROM celestia.task_traces WHERE created_at>=to_timestamp($1) AND created_at<to_timestamp($2)"
            }
            ["balances"] => {
                self.require(Audit)?;
                "SELECT window_id AS id,starts_at,ends_at,ceiling::text,held::text,spent::text,currency,
                    greatest(spent-ceiling,0)::text AS overage,(ceiling-spent-held)::text AS available,
                    thresholds,warning_version,ARRAY(SELECT threshold FROM celestia.budget_warnings a
                    WHERE a.window_id=b.window_id ORDER BY threshold) AS crossed
                 FROM celestia.budget_windows b WHERE rank=1 AND starts_at<to_timestamp($2) AND ends_at>to_timestamp($1)"
            }
            ["teams"] => {
                self.require(Members)?;
                "SELECT t.team_id AS id,t.name,p.members,p.version FROM celestia.teams t JOIN celestia.team_projects p USING(org_id,team_id)"
            }
            ["members"] => {
                self.require(Members)?;
                "SELECT u.user_id AS id,u.subject,m.is_owner,r.role,r.version FROM celestia.users u JOIN celestia.memberships m USING(org_id,user_id) LEFT JOIN celestia.role_bindings r USING(org_id,user_id)"
            }
            ["projects"] if self.role == Role::Owner => {
                "SELECT project_id AS id,name,version FROM celestia.owner_projects($3)"
            }
            ["projects"] => "SELECT project_id AS id,name,version FROM celestia.projects",
            ["my-models"] => {
                self.require(Use)?;
                let envelope: Option<String> = sqlx::query_scalar(
                    "SELECT envelope::text FROM celestia.revisions ORDER BY revision DESC LIMIT 1",
                )
                .fetch_optional(&mut *tx)
                .await?;
                let mut aliases = Vec::new();
                if let Some(raw) = envelope {
                    let revision: gateway_contracts::registry::Envelope =
                        serde_json::from_str(&raw).map_err(|_| INVALID)?;
                    let draft = revision.revision.payload;
                    if revision.revision.expires_at > now as u64
                        && let Some(policy) = draft
                            .policies
                            .iter()
                            .find(|p| p.principal == self.actor.to_string())
                    {
                        for alias in draft.routes.keys() {
                            let permission = format!("model:{alias}");
                            if policy.allow.contains(&permission)
                                && !policy.deny.contains(&permission)
                            {
                                aliases.push(alias.clone())
                            }
                        }
                    }
                }
                return Ok(json!({"data":aliases}));
            }
            ["keys" | "my-keys"] => {
                if path == ["my-keys"] {
                    self.require(Use)?;
                    by_id = Some("own")
                } else {
                    self.require(Keys)?;
                }
                "SELECT k.key_id AS id,k.principal,k.prefix,k.expires_at,k.revoked_at,k.version,statement_timestamp() AS server_time,
                    k.permissions,k.paused,k.rotated,k.rpm,k.tpm,k.team_id,w.ceiling::text AS budget,w.currency,
                    (w.ceiling-w.held-w.spent)::text AS remaining,
                    (SELECT count(*) FROM celestia.reservations r WHERE r.key_id=k.key_id) AS attempts,
                    coalesce((SELECT jsonb_object_agg(currency,total) FROM
                     (SELECT l.currency,sum(l.amount)::text AS total FROM celestia.reservations r
                      JOIN celestia.ledger_entries l USING(org_id,project_id,reservation_id)
                      WHERE r.key_id=k.key_id GROUP BY l.currency) cost),'{}') AS charges
                 FROM celestia.api_keys k LEFT JOIN celestia.budget_windows w ON w.window_id=k.budget_window WHERE ($4 IS NULL OR k.principal=$3)"
            }
            ["usage"] => {
                self.require(Audit)?;
                "SELECT r.reservation_id AS id,r.request_id,r.attempt_id,r.task_id,r.state,
                    r.estimate::text,r.rate_id,r.created_at,
                    p.provider,p.model,k.prefix AS key_prefix,coalesce(sum(l.amount),0)::text AS posted,p.currency,
                    max(u.input_uncached)::text AS input_uncached,max(u.input_cached)::text AS input_cached,
                    max(u.output)::text AS output_tokens,max(u.hosted_tool) AS hosted_tool,max(u.hosted_fee)::text AS hosted_fee
                 FROM celestia.reservations r
                 LEFT JOIN celestia.api_keys k ON (k.org_id,k.project_id,k.key_id)=(r.org_id,r.project_id,r.key_id)
                 LEFT JOIN celestia.ledger_entries l ON (l.org_id,l.project_id,l.reservation_id)=(r.org_id,r.project_id,r.reservation_id)
                 LEFT JOIN celestia.usage_events u ON (u.org_id,u.project_id,u.reservation_id,u.event_id)=
                    (r.org_id,r.project_id,r.reservation_id,l.entry_id) AND l.reason IS NULL
                 JOIN celestia.price_versions p ON (p.org_id,p.project_id,p.rate_id)=(r.org_id,r.project_id,r.rate_id)
                 WHERE r.created_at>=to_timestamp($1) AND r.created_at<to_timestamp($2)
                 GROUP BY r.org_id,r.project_id,r.reservation_id,p.currency,p.provider,p.model,k.prefix"
            }
            ["deliveries"] => {
                self.require(Audit)?;
                "SELECT d.id,d.event_id,d.sink,d.state,d.attempts,d.version,d.last_result,d.next_at,o.kind
                 FROM celestia.webhook_deliveries d JOIN celestia.outbox o USING(org_id,project_id,event_id)
                 WHERE o.created_at>=to_timestamp($1) AND o.created_at<to_timestamp($2)"
            }
            ["audit"] => {
                self.require(Audit)?;
                "SELECT id,actor,action,resource,created_at,reason,changes FROM celestia.audit_events WHERE created_at>=to_timestamp($1) AND created_at<to_timestamp($2)"
            }
            ["tasks"] => {
                self.require(OwnTasks)?;
                "SELECT t.task_id AS id,t.agent_id,t.state,t.version FROM celestia.tasks t WHERE principal_id=$3::uuid AND created_at>=to_timestamp($1) AND created_at<to_timestamp($2)"
            }
            ["traces", trace] => {
                self.require(Audit)?;
                by_id = Some(*trace);
                "SELECT request_id AS id,trace_id,task_id,action,outcome,created_at FROM celestia.task_traces WHERE trace_id=$4 AND created_at>=to_timestamp($1) AND created_at<to_timestamp($2)"
            }
            ["revisions"] => {
                self.require(Audit)?;
                "SELECT revision AS id,digest,created_at FROM celestia.revisions WHERE created_at>=to_timestamp($1) AND created_at<to_timestamp($2)"
            }
            ["revisions", id, "status"] => {
                self.require(Audit)?;
                let version = id.parse::<i64>().map_err(|_| INVALID)?;
                let rows:Vec<String>=sqlx::query_scalar("SELECT json_build_object('node',node_id,'accepted',accepted,'reason',reason)::text FROM celestia.node_acks WHERE revision=$1 ORDER BY node_id")
                    .bind(version).fetch_all(&mut *tx).await?;
                tx.commit().await?;
                let applied = self
                    .state
                    .registry
                    .applied(version)
                    .await
                    .map_err(|_| MISSING)?;
                let nodes: Vec<Value> = rows
                    .iter()
                    .map(|s| serde_json::from_str(s).unwrap())
                    .collect();
                return Ok(json!({"applied":applied,"nodes":nodes}));
            }
            [k] if KINDS.contains(k) => {
                self.require(Drafts)?;
                by_id = Some(kind);
                "SELECT id,name,settings,enabled,version FROM celestia.resource_drafts WHERE kind=$4"
            }
            _ => return Err(MISSING),
        };
        // Only literal projections above enter SQL. Filter values remain bound parameters.
        let sql = format!(
            "WITH filters AS (SELECT $1::float8,$2::float8,$3::uuid,$4::text)
            SELECT row_to_json(item)::text FROM ({query}) item ORDER BY id LIMIT $5 OFFSET $6"
        );
        let mut rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(since as f64)
            .bind(until as f64)
            .bind(self.actor)
            .bind(by_id)
            .bind(i64::from(limit) + 1)
            .bind(i64::from(cursor))
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let next = if rows.len() > limit as usize {
            rows.pop();
            cursor.checked_add(limit.into())
        } else {
            None
        };
        let data: Vec<Value> = rows
            .iter()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        Ok(json!({"data":data,"next_cursor":next}))
    }
}
