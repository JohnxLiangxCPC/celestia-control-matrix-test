//! Key administration takes a trusted, authenticated actor. Never accept actor IDs from headers.
use crate::store::Tenant;
use gateway_contracts::{ExecutionContext, Scope, V1};
use gateway_runtime::ports::Clock;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Unauthorized,
    Forbidden,
    Conflict,
    Invalid,
    NotFound,
    Unavailable,
}

impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Unavailable
    }
}

pub struct KeyService<C> {
    pub pool: PgPool,
    pub clock: C,
}

/// Key authentication for one in-flight request. Never store across requests.
/// The verified identity is available only through an exact grant check.
pub struct VerifiedKey {
    context: ExecutionContext,
    permissions: std::collections::HashSet<String>,
}

impl VerifiedKey {
    pub fn authorize(&self, action: &str, resource: &str) -> Result<&ExecutionContext, Failure> {
        if action.is_empty()
            || action.contains(':')
            || resource.is_empty()
            || !self.permissions.contains(&format!("{action}:{resource}"))
        {
            return Err(Failure::Forbidden);
        }
        Ok(&self.context)
    }
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Limits {
    pub team_id: Option<Uuid>,
    pub rpm: Option<i32>,
    pub tpm: Option<i32>,
    pub budget: Option<crate::quota::Amount>,
    pub currency: Option<String>,
}
pub(crate) enum Authority {
    Administrator(i64),
    Personal(i64),
}
pub struct Issue {
    pub principal: Uuid,
    pub permissions: Vec<String>,
    pub expires_ms: i64,
    pub idempotency_key: String,
    pub rotate: Option<(Uuid, u32)>, // previous key and grace in milliseconds
}

// Deliberately no Debug or Serialize: only the first response can disclose the secret.
pub struct Issued {
    pub id: Uuid,
    pub plaintext: Option<String>,
}

type Tx = Transaction<'static, Postgres>;

async fn admin(tx: &mut Tx, actor: Uuid) -> Result<(), Failure> {
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS (
        SELECT FROM celestia.memberships WHERE user_id=$1 AND is_owner
        UNION ALL SELECT FROM celestia.role_bindings WHERE user_id=$1 AND role='admin')",
    )
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?;
    if allowed {
        Ok(())
    } else {
        Err(Failure::Forbidden)
    }
}

async fn audit(
    tx: &mut Tx,
    scope: Tenant,
    actor: Uuid,
    action: &str,
    id: Uuid,
    reason: &str,
) -> Result<(), Failure> {
    sqlx::query(
        "INSERT INTO celestia.audit_events(org_id,project_id,actor,action,resource,reason,changes)
        VALUES ($1,$2,$3,$4,$5,$6,jsonb_build_object('revoked',$4::text='key.revoke'))",
    )
    .bind(scope.org)
    .bind(scope.project)
    .bind(actor)
    .bind(action)
    .bind(id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl<C: Clock> KeyService<C> {
    fn now(&self) -> Result<i64, Failure> {
        self.clock.now_ms().try_into().map_err(|_| Failure::Invalid)
    }

    pub async fn issue(
        &self,
        scope: Tenant,
        actor: Uuid,
        request: Issue,
    ) -> Result<Issued, Failure> {
        self.issue_audited(
            scope,
            actor,
            request,
            "internal issuance",
            Limits::default(),
            Authority::Administrator(1),
        )
        .await
    }

    pub(crate) async fn issue_audited(
        &self,
        scope: Tenant,
        actor: Uuid,
        request: Issue,
        reason: &str,
        mut limits: Limits,
        authority: Authority,
    ) -> Result<Issued, Failure> {
        let mut tx = scope.begin(&self.pool).await?;
        let (version, personal) = match authority {
            Authority::Administrator(version) => {
                admin(&mut tx, actor).await?;
                (version, false)
            }
            Authority::Personal(version)
                if actor == request.principal && matches!(request.rotate, Some((_, 0))) =>
            {
                (version, true)
            }
            _ => return Err(Failure::Forbidden),
        };
        let now = self.now()?;
        let action = if request.rotate.is_some() {
            "key.rotate"
        } else {
            "key.issue"
        };
        if request.idempotency_key.is_empty() || request.permissions.is_empty() {
            return Err(Failure::Invalid);
        }
        let mut hash = Sha256::new();
        hash.update(request.principal.as_bytes());
        hash.update(request.expires_ms.to_be_bytes());
        if let Some((old, grace)) = request.rotate {
            hash.update(old.as_bytes());
            hash.update(grace.to_be_bytes());
        }
        for permission in &request.permissions {
            hash.update((permission.len() as u64).to_be_bytes());
            hash.update(permission.as_bytes());
        }
        if limits.rpm.is_some_and(|v| v < 1)
            || limits.tpm.is_some_and(|v| v < 1)
            || limits
                .budget
                .is_some_and(|b| b <= crate::quota::Amount::ZERO)
            || limits.currency.is_some() != limits.budget.is_some()
            || limits
                .currency
                .as_ref()
                .is_some_and(|c| c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()))
        {
            return Err(Failure::Invalid);
        }
        if limits.rpm.is_some()
            || limits.tpm.is_some()
            || limits.team_id.is_some()
            || limits.budget.is_some()
        {
            if request.rotate.is_some() {
                return Err(Failure::Invalid);
            }
            hash.update(serde_json::to_vec(&limits).map_err(|_| Failure::Invalid)?);
        }
        let digest = hash.finalize().to_vec();
        let id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT INTO celestia.idempotency_records
            (org_id,project_id,principal,action,idempotency_key,payload_digest,result_id)
            VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
        )
        .bind(scope.org)
        .bind(scope.project)
        .bind(actor)
        .bind(action)
        .bind(&request.idempotency_key)
        .bind(&digest)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let prior: Uuid = sqlx::query_scalar(
                "SELECT result_id FROM celestia.idempotency_records
                WHERE principal=$1 AND action=$2 AND idempotency_key=$3 AND payload_digest=$4",
            )
            .bind(actor)
            .bind(action)
            .bind(&request.idempotency_key)
            .bind(digest)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Failure::Conflict)?;
            tx.commit().await?;
            return Ok(Issued {
                id: prior,
                plaintext: None,
            });
        }
        if request.expires_ms <= now {
            return Err(Failure::Invalid);
        }
        let mut parent: Option<Uuid> = None;
        let mut budget_window: Option<Uuid> = None;
        if let Some((old, grace)) = request.rotate {
            let until = now.checked_add(i64::from(grace)).ok_or(Failure::Invalid)?;
            let changed = sqlx::query(
                "UPDATE celestia.api_keys SET
                expires_at=least(expires_at,to_timestamp($1::bigint/1000.0)),version=version+1,rotated=true
                WHERE key_id=$2 AND principal=$3 AND revoked_at IS NULL AND version=$6 AND NOT paused AND NOT rotated
                  AND expires_at>to_timestamp($4::bigint/1000.0) AND permissions=$5 AND (NOT $7 OR expires_at>=to_timestamp($8::bigint/1000.0))
                RETURNING coalesce(parent_key,key_id) AS root,budget_window,team_id,rpm,tpm",
            )
            .bind(until)
            .bind(old)
            .bind(request.principal)
            .bind(now)
            .bind(&request.permissions).bind(version).bind(personal).bind(request.expires_ms)
            .fetch_optional(&mut *tx).await?.ok_or(Failure::Conflict)?;
            parent = Some(changed.try_get("root")?);
            limits.team_id = changed.try_get("team_id")?;
            limits.rpm = changed.try_get("rpm")?;
            limits.tpm = changed.try_get("tpm")?;
            budget_window = changed.try_get("budget_window")?;
        }
        if let Some(team) = limits.team_id {
            let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM celestia.team_projects WHERE team_id=$1 AND $2=ANY(members))")
            .bind(team).bind(request.principal).fetch_one(&mut *tx).await?;
            if !ok {
                return Err(Failure::Forbidden);
            }
        }
        if let Some(amount) = limits.budget {
            budget_window=Some(sqlx::query_scalar("INSERT INTO celestia.budget_windows(org_id,project_id,rank,subject_id,starts_at,ends_at,currency,ceiling)
             VALUES ($1,$2,2,$3,to_timestamp($4::bigint/1000),'infinity',$5,$6::text::numeric) RETURNING window_id")
            .bind(scope.org).bind(scope.project).bind(id).bind(now).bind(&limits.currency).bind(amount.to_string()).fetch_one(&mut *tx).await?);
        }
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|_| Failure::Unavailable)?;
        let prefix = format!("ct.{}.{}.{}", scope.org, scope.project, id);
        let suffix: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        let token = format!("{prefix}.{suffix}");
        let verifier = Sha256::digest(token.as_bytes()).to_vec();
        sqlx::query(
            "INSERT INTO celestia.api_keys
            (org_id,project_id,key_id,principal,prefix,verifier,permissions,expires_at,team_id,parent_key,budget_window,rpm,tpm)
            VALUES ($1,$2,$3,$4,$5,$6,$7,to_timestamp($8::bigint/1000.0),$9,$10,$11,$12,$13)",
        )
        .bind(scope.org)
        .bind(scope.project)
        .bind(id)
        .bind(request.principal)
        .bind(prefix)
        .bind(verifier)
        .bind(&request.permissions)
        .bind(request.expires_ms).bind(limits.team_id).bind(parent).bind(budget_window).bind(limits.rpm).bind(limits.tpm)
        .execute(&mut *tx)
        .await?;
        audit(&mut tx, scope, actor, action, id, reason).await?;
        tx.commit().await?;
        Ok(Issued {
            id,
            plaintext: Some(token),
        })
    }

    pub async fn revoke(&self, scope: Tenant, actor: Uuid, id: Uuid) -> Result<(), Failure> {
        self.revoke_at_version(scope, actor, id, None).await
    }

    pub async fn revoke_at_version(
        &self,
        scope: Tenant,
        actor: Uuid,
        id: Uuid,
        expected: Option<i64>,
    ) -> Result<(), Failure> {
        self.revoke_audited(scope, actor, id, expected, "internal revocation", false)
            .await
    }

    pub(crate) async fn revoke_audited(
        &self,
        scope: Tenant,
        actor: Uuid,
        id: Uuid,
        expected: Option<i64>,
        reason: &str,
        personal: bool,
    ) -> Result<(), Failure> {
        let mut tx = scope.begin(&self.pool).await?;
        if !personal {
            admin(&mut tx, actor).await?;
        }
        let changed = sqlx::query(
            "UPDATE celestia.api_keys SET revoked_at=to_timestamp($1::bigint/1000.0),
            version=version+1 WHERE key_id=$2 AND revoked_at IS NULL AND ($3::bigint IS NULL OR version=$3) AND (NOT $4 OR principal=$5)",
        )
        .bind(self.now()?)
        .bind(id)
        .bind(expected).bind(personal).bind(actor)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Err(Failure::NotFound);
        }
        audit(&mut tx, scope, actor, "key.revoke", id, reason).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn authorize(
        &self,
        key: &str,
        action: &str,
        resource: &str,
    ) -> Result<ExecutionContext, Failure> {
        let verified = self.verify(key).await?;
        verified.authorize(action, resource)?;
        Ok(verified.context)
    }

    pub async fn verify(&self, key: &str) -> Result<VerifiedKey, Failure> {
        // The public prefix is a lookup hint only. Trust no identity before digest verification.
        const TOKEN_LEN: usize = "ct.".len() + 3 * (36 + 1) + 64;
        if key.len() != TOKEN_LEN {
            return Err(Failure::Unauthorized);
        }
        let mut fields = key.split('.');
        if fields.next() != Some("ct") {
            return Err(Failure::Unauthorized);
        }
        let mut parse = || {
            fields
                .next()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or(Failure::Unauthorized)
        };
        let tenant = Tenant {
            org: parse()?,
            project: parse()?,
        };
        let id = parse()?;
        let mut tx = tenant.begin(&self.pool).await?;
        let row = sqlx::query(
            "SELECT verifier, principal, permissions FROM celestia.api_keys k
            WHERE key_id=$1 AND revoked_at IS NULL AND NOT paused
              AND (k.team_id IS NULL OR EXISTS(SELECT FROM celestia.team_projects t WHERE t.team_id=k.team_id AND k.principal=ANY(t.members))) AND expires_at>to_timestamp($2::bigint/1000.0)",
        )
        .bind(id)
        .bind(self.now()?)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Failure::Unauthorized)?;
        let digest: Vec<u8> = row.try_get("verifier")?;
        if !bool::from(digest.ct_eq(&Sha256::digest(key.as_bytes()))) {
            return Err(Failure::Unauthorized);
        }
        let permissions: Vec<String> = row.try_get("permissions")?;
        let principal = row.try_get::<Uuid, _>("principal")?.to_string();
        tx.commit().await?;
        let context = ExecutionContext {
            schema_version: V1,
            scope: Scope {
                org_id: tenant.org.to_string(),
                project_id: tenant.project.to_string(),
            },
            key_id: id.to_string(),
            principal_id: principal.clone(),
            subject_id: principal,
            request_id: Uuid::new_v4().to_string(),
            trace_id: Uuid::new_v4().simple().to_string(),
            task_id: None,
            parent_task_id: None,
            agent_id: None,
            delegation_depth: 0,
            policy_revision: 0,
        };
        Ok(VerifiedKey {
            context,
            permissions: permissions.into_iter().collect(),
        })
    }
}
