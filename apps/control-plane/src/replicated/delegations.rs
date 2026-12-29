//! Single-hop, single-use authority from the synthetic review backend.
use super::*;
use gateway_runtime::ports::TaskId;

impl App {
    pub(super) async fn delegate(
        &self,
        root: &ExecutionContext,
        agent: &str,
        body: &Value,
    ) -> Result<Value, Code> {
        let task = uuid(body, "task_id")?;
        let audience = string(body, "audience")?;
        let permission = match audience {
            "llm" => "model:review",
            "mcp" => "tool:github__read_pr",
            _ => return Err(DENY),
        };
        let expires = body["expires_at"].as_u64().ok_or(BAD)?;
        if body["scope"] != json!([permission])
            || agent != "review"
            || root.delegation_depth != 0
            || expires <= now()
            || expires > now() + 60
        {
            return Err(DENY);
        }
        let mut child = root.clone();
        child.task_id = Some(TaskId(task.to_string()));
        child.agent_id = Some(agent.into());
        child.delegation_depth = 1;
        child.request_id = Uuid::new_v4().to_string();
        let token = format!("dg_{}", Uuid::new_v4().simple());
        let mut tx = self.begin().await?;
        let inserted=sqlx::query(
            "INSERT INTO celestia.delegations(org_id,project_id,task_id,permission,audience,digest,context,expires_at)
             SELECT t.org_id,t.project_id,t.task_id,$2,$3,sha256(convert_to($4,'UTF8')),$5::text::jsonb,to_timestamp($6::bigint)
             FROM celestia.tasks t JOIN celestia.api_keys k
               ON (k.org_id,k.project_id,k.key_id)=(t.org_id,t.project_id,t.origin_key)
             WHERE t.task_id=$1 AND t.origin_key=$7 AND t.principal_id=k.principal AND t.agent_id='review'
               AND t.backend='https://review.invalid' AND t.state='working' AND t.deadline>=to_timestamp($6::bigint)
               AND $2=ANY(k.permissions) AND k.revoked_at IS NULL AND k.expires_at>=to_timestamp($6::bigint)
             ON CONFLICT DO NOTHING")
            .bind(task).bind(permission).bind(audience).bind(&token)
            .bind(json!(child).to_string()).bind(expires as i64).bind(root.key_id.parse::<Uuid>().map_err(|_|BAD)?)
            .execute(&mut *tx).await.map_err(|_|FAIL)?;
        if inserted.rows_affected() != 1 {
            return Err(DENY);
        }
        tx.commit().await.map_err(|_| FAIL)?;
        Ok(json!({"token":token}))
    }

    pub(super) async fn redeem(
        &self,
        peer: &Peer,
        credential: &str,
        grant: &str,
    ) -> Result<ExecutionContext, Code> {
        let mut tx = self.begin().await?;
        let raw: String = sqlx::query_scalar(
            "UPDATE celestia.delegations d SET consumed_at=now()
             FROM celestia.tasks t JOIN celestia.api_keys k
               ON (k.org_id,k.project_id,k.key_id)=(t.org_id,t.project_id,t.origin_key)
             WHERE (d.org_id,d.project_id,d.task_id)=(t.org_id,t.project_id,t.task_id)
               AND d.digest=sha256(convert_to($1,'UTF8')) AND d.audience=$2 AND d.permission=$3
               AND d.consumed_at IS NULL AND d.expires_at>now() AND t.deadline>now()
               AND t.state='working' AND k.revoked_at IS NULL AND k.expires_at>now()
               AND d.permission=ANY(k.permissions) RETURNING d.context::text",
        )
        .bind(credential)
        .bind(peer.role())
        .bind(grant)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| FAIL)?
        .ok_or(DENY)?;
        tx.commit().await.map_err(|_| FAIL)?;
        serde_json::from_str(&raw).map_err(|_| FAIL)
    }
}
