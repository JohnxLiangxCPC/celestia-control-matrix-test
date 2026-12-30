use super::*;
use crate::{
    config,
    identity::keys::{Failure, Issue, KeyService},
};
use Permission::*;
use gateway_runtime::ports::Clock;

struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        jsonwebtoken::get_current_timestamp() * 1000
    }
}

impl From<Failure> for Error {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Invalid => INVALID,
            Failure::Unauthorized => UNAUTH,
            Failure::Forbidden => DENIED,
            Failure::NotFound => MISSING,
            Failure::Conflict => Error(StatusCode::CONFLICT),
            Failure::Unavailable => Error(StatusCode::SERVICE_UNAVAILABLE),
        }
    }
}

impl Session<'_> {
    pub(super) async fn write(
        &self,
        method: &Method,
        parts: &[&str],
        input: &Value,
        headers: &HeaderMap,
    ) -> Result<Value> {
        let scope = self.scope;
        let registry = &self.state.registry;
        let reason = string(input, "reason")?;
        // Reject common credential formats pasted into a change description.
        if reason.chars().any(char::is_control)
            || reason.split_whitespace().any(|word| {
                let lower = word.to_ascii_lowercase();
                lower.contains("ct.") && word.len() > 100
                    || lower == "bearer"
                    || lower.starts_with("sk-") && word.len() > 16
                    || lower.contains("eyj") && word.matches('.').count() >= 2
            })
        {
            return Err(INVALID);
        }
        let confirmed = input["confirm"] == true;
        let post = method == Method::POST;
        if post && let ["deliveries", id, "replay"] = parts {
            self.require(Publish)?;
            if !confirmed {
                return Err(INVALID);
            }
            let id = uuid(id)?;
            let mut tx = scope.begin(&registry.pool).await?;
            let event:Uuid=sqlx::query_scalar("UPDATE celestia.webhook_deliveries SET state='queued',attempts=0,next_at=now(),version=version+1
                WHERE id=$1 AND version=$2 AND state='failed' RETURNING event_id")
                .bind(id).bind(version(headers)?).fetch_optional(&mut *tx).await?.ok_or(STALE)?;
            sqlx::query("INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,reason,changes)
                VALUES($1,$2,$3,'webhook.replay',$4,$5,jsonb_build_object('event_id',$6::uuid))")
                .bind(scope.org).bind(scope.project).bind(self.actor).bind(id).bind(reason).bind(event)
                .execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(json!({"event_id":event}));
        }
        if !post && let ["balances", id, "warnings"] = parts {
            self.require(Budgets)?;
            if !confirmed || input.as_object().is_none_or(|v| v.len() != 3) {
                return Err(INVALID);
            }
            let id = uuid(id)?;
            let mut thresholds: Vec<i16> =
                serde_json::from_value(input["thresholds"].clone()).map_err(|_| INVALID)?;
            thresholds.sort_unstable();
            if thresholds.len() > 10
                || thresholds.iter().any(|t| !(1..=100).contains(t))
                || thresholds.windows(2).any(|w| w[0] == w[1])
            {
                return Err(INVALID);
            }
            let mut tx = scope.begin(&registry.pool).await?;
            let updated: i64 = sqlx::query_scalar(
                "UPDATE celestia.budget_windows SET thresholds=$1,warning_version=warning_version+1
                WHERE window_id=$2 AND rank=1 AND warning_version=$3 RETURNING warning_version",
            )
            .bind(&thresholds)
            .bind(id)
            .bind(version(headers)?)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(STALE)?;
            sqlx::query("INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,reason,changes)
                VALUES($1,$2,$3,'budget.warnings',$4,$5,jsonb_build_object('thresholds',$6::smallint[],'version',$7::bigint))")
                .bind(scope.org).bind(scope.project).bind(self.actor).bind(id).bind(reason).bind(&thresholds).bind(updated)
                .execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(json!({"version":updated}));
        }
        if !post && let ["reconciliations", id] = parts {
            return self.assign(uuid(id)?, input, version(headers)?).await;
        }
        let actor = self.actor;
        let now = jsonwebtoken::get_current_timestamp();
        if parts.first() == Some(&"keys") && post {
            self.require(Keys)?;
            if !confirmed {
                return Err(INVALID);
            }
            let keys = KeyService {
                pool: registry.pool.clone(),
                clock: SystemClock,
            };
            let rotate = match parts {
                ["keys"] => None,
                ["keys", id, "rotate"] => {
                    if version(headers)? != 1 {
                        return Err(STALE);
                    }
                    let grace = input["grace_ms"]
                        .as_u64()
                        .filter(|g| *g <= 86400000)
                        .ok_or(INVALID)?;
                    Some((uuid(id)?, grace as u32))
                }
                ["keys", id, "revoke"] => {
                    keys.revoke_audited(scope, actor, uuid(id)?, Some(version(headers)?), reason)
                        .await
                        .map_err(|e| {
                            if e == Failure::NotFound {
                                STALE
                            } else {
                                e.into()
                            }
                        })?;
                    return Ok(json!({"revoked":true}));
                }
                _ => return Err(MISSING),
            };
            let permissions: Vec<String> =
                serde_json::from_value(input["permissions"].clone()).map_err(|_| INVALID)?;
            if permissions.iter().any(|p|!matches!(p.split_once(':'),Some(("model"|"tool"|"agent",v)) if !v.is_empty() && !v.contains('*'))){return Err(DENIED)}
            let principal = uuid(string(input, "principal")?)?;
            if self.role == Role::Admin {
                if principal != actor {
                    return Err(DENIED);
                }
                let mut tx = scope.begin(&registry.pool).await?;
                let raw: Option<String> = sqlx::query_scalar(
                    "SELECT envelope::text FROM celestia.revisions ORDER BY revision DESC LIMIT 1",
                )
                .fetch_optional(&mut *tx)
                .await?;
                tx.commit().await?;
                let revision: gateway_contracts::registry::Envelope =
                    serde_json::from_str(&raw.ok_or(DENIED)?).map_err(|_| DENIED)?;
                if revision.revision.expires_at <= now
                    || !revision.revision.payload.policies.iter().any(|p| {
                        p.principal == actor.to_string()
                            && permissions
                                .iter()
                                .all(|v| p.allow.contains(v) && !p.deny.contains(v))
                    })
                {
                    return Err(DENIED);
                }
            }
            let request = Issue {
                principal,
                permissions,
                expires_ms: input["expires_ms"].as_i64().ok_or(INVALID)?,
                idempotency_key: headers
                    .get("idempotency-key")
                    .and_then(|s| s.to_str().ok())
                    .ok_or(INVALID)?
                    .to_owned(),
                rotate,
            };
            let issued = keys.issue_audited(scope, actor, request, reason).await?;
            return Ok(
                json!({"id":issued.id.to_string(),"key":issued.plaintext,"status":"issued"}),
            );
        }
        if let ["revisions", id, operation] = parts
            && post
        {
            self.require(Publish)?;
            let expected = version(headers)? as u64;
            let number = id.parse::<i64>().map_err(|_| INVALID)?;
            let result = match *operation {
                "validate" | "publish" => {
                    if number <= 0 || number as u64 != expected + 1 {
                        return Err(STALE);
                    }
                    let draft: gateway_contracts::registry::Draft =
                        serde_json::from_value(input["draft"].clone()).map_err(|_| INVALID)?;
                    if draft.scope.org_id != scope.org.to_string()
                        || draft.scope.project_id != scope.project.to_string()
                    {
                        return Err(DENIED);
                    }
                    if *operation == "validate" {
                        let envelope =
                            config::compile(draft, &registry.inventory, number as u64, now)
                                .map_err(|_| INVALID)?;
                        return Ok(json!({"valid":true,"digest":envelope.digest}));
                    }
                    if !confirmed {
                        return Err(INVALID);
                    }
                    registry
                        .publish_audited(actor, draft, expected, now, reason, None)
                        .await
                }
                "rollback" if confirmed => {
                    registry
                        .rollback_audited(actor, number, expected, now, reason)
                        .await
                }
                _ => return Err(INVALID),
            }
            .map_err(|e| match e {
                config::publish::Error::Forbidden => DENIED,
                config::publish::Error::Conflict => STALE,
                config::publish::Error::Missing => MISSING,
                config::publish::Error::Db(e) => e.into(),
                _ => INVALID,
            })?;
            return Ok(json!({"revision":result.revision.revision,"digest":result.digest}));
        }
        let mut tx = scope.begin(&registry.pool).await?;
        let (id, action, version_no) = match parts {
            ["projects"] if post => {
                self.require(Members)?;
                let id = Uuid::new_v4();
                sqlx::query("SELECT set_config('celestia.project_id',$1,true)")
                    .bind(id.to_string())
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "INSERT INTO celestia.projects(org_id,project_id,name) VALUES ($1,$2,$3)",
                )
                .bind(scope.org)
                .bind(id)
                .bind(string(input, "name")?)
                .execute(&mut *tx)
                .await?;
                sqlx::query("SELECT set_config('celestia.project_id',$1,true)")
                    .bind(scope.project.to_string())
                    .execute(&mut *tx)
                    .await?;
                (id, "project.create".into(), 1)
            }
            ["members"] | ["members", _] => {
                self.require(Members)?;
                if !confirmed {
                    return Err(INVALID);
                }
                let role = string(input, "role")?;
                if !matches!(role, "developer" | "auditor" | "admin") {
                    return Err(INVALID);
                }
                if post && parts.len() == 1 {
                    let id = Uuid::new_v4();
                    sqlx::query(
                        "INSERT INTO celestia.users(org_id,user_id,subject) VALUES ($1,$2,$3)",
                    )
                    .bind(scope.org)
                    .bind(id)
                    .bind(string(input, "subject")?)
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query("INSERT INTO celestia.memberships(org_id,user_id) VALUES ($1,$2)")
                        .bind(scope.org)
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query("INSERT INTO celestia.role_bindings(org_id,project_id,user_id,role) VALUES ($1,$2,$3,$4)")
                        .bind(scope.org).bind(scope.project).bind(id).bind(role).execute(&mut *tx).await?;
                    (id, "member.create".into(), 1)
                } else if !post && parts.len() == 2 {
                    let id = uuid(parts[1])?;
                    let next = sqlx::query_scalar(
                        "UPDATE celestia.role_bindings SET role=$1,version=version+1
                        WHERE user_id=$2 AND version=$3 RETURNING version",
                    )
                    .bind(role)
                    .bind(id)
                    .bind(version(headers)?)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or(STALE)?;
                    (id, "member.role".into(), next)
                } else {
                    return Err(MISSING);
                }
            }
            [kind, ..] if KINDS.contains(kind) => {
                self.require(if *kind == "budgets" { Budgets } else { Drafts })?;
                let settings = &input["settings"];
                if !settings.is_object() {
                    return Err(INVALID);
                }
                if *kind == "providers"
                    && !registry
                        .inventory
                        .secrets
                        .contains(string(settings, "secret_ref")?)
                {
                    return Err(DENIED);
                }
                if settings.as_object().unwrap().keys().any(|k| {
                    !matches!(
                        k.as_str(),
                        "adapter"
                            | "secret_ref"
                            | "model"
                            | "provider"
                            | "priority"
                            | "weight"
                            | "rate_id"
                            | "allow"
                            | "deny"
                            | "limit"
                            | "currency"
                            | "backend"
                            | "version"
                            | "capabilities"
                    )
                }) {
                    return Err(INVALID);
                }
                let enabled = input
                    .get("enabled")
                    .map(|v| v.as_bool().ok_or(INVALID))
                    .transpose()?
                    .unwrap_or(true);
                if (*kind == "budgets" || !enabled) && !confirmed {
                    return Err(INVALID);
                }
                if post && parts.len() == 1 {
                    let id:Uuid=sqlx::query_scalar("INSERT INTO celestia.resource_drafts(org_id,project_id,kind,name,settings,enabled)
                        VALUES($1,$2,$3,$4,$5::text::jsonb,$6) RETURNING id")
                        .bind(scope.org).bind(scope.project).bind(kind).bind(string(input,"name")?).bind(settings.to_string()).bind(enabled).fetch_one(&mut *tx).await?;
                    (id, format!("{kind}.create"), 1)
                } else if !post && parts.len() == 2 {
                    let id = uuid(parts[1])?;
                    let next=sqlx::query_scalar("UPDATE celestia.resource_drafts SET settings=$1::text::jsonb,enabled=$2,version=version+1
                        WHERE id=$3 AND kind=$4 AND version=$5 RETURNING version")
                        .bind(settings.to_string()).bind(enabled).bind(id).bind(kind).bind(version(headers)?).fetch_optional(&mut *tx).await?.ok_or(STALE)?;
                    (id, format!("{kind}.update"), next)
                } else {
                    return Err(MISSING);
                }
            }
            _ => return Err(MISSING),
        };
        let version_no: i64 = version_no;
        sqlx::query("INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,reason,changes)
            VALUES($1,$2,$3,$4,$5,$6,jsonb_build_object('version',$7::bigint))")
            .bind(scope.org).bind(scope.project).bind(actor).bind(action).bind(id).bind(reason).bind(version_no)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"id":id.to_string(),"version":version_no}))
    }
}
