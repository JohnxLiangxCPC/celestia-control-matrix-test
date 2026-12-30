//! Stored references are capabilities of a single authorized key and deployment.
use super::{Endpoint, Error, Result};
use gateway_control::quota::Ledger;
use gateway_runtime::ports::TokenUsage;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

pub(crate) struct Handle {
    pub alias: String,
    pub reservation: Uuid,
    pub status: Option<String>,
    pub posted: bool,
    pending: bool,
    usage: Option<TokenUsage>,
    pub remote: Option<String>,
    pub approval: Option<String>,
    pub consumed: bool,
    pub waiting: Vec<String>,
    deployment: Uuid,
    provider: String,
    model: String,
    origin: String,
    secret_ref: String,
}
impl Handle {
    /// Skip a second transaction only for an identical, already accounted receipt.
    pub fn accounted(&self, status: &str, calls: &[String], usage: Option<&TokenUsage>) -> bool {
        self.status.as_deref() == Some(status)
            && self.waiting == calls
            && match status {
                "queued" | "in_progress" => true,
                _ if usage.is_some() => self.posted && self.usage.as_ref() == usage,
                _ => self.pending,
            }
    }

    pub fn matches(&self, endpoint: &Endpoint) -> bool {
        let b = &endpoint.config;
        b.storage_deployment == Some(self.deployment)
            && self.provider == b.provider
            && self.model == b.model
            && self.origin == b.origin
            && self.secret_ref == b.secret_ref
    }
}

pub(crate) async fn lookup(
    ledger: &Ledger,
    id: &str,
    principal: &str,
    key: Uuid,
    task: Option<Uuid>,
) -> Result<Option<Handle>> {
    let mut tx = ledger
        .tenant
        .begin(&ledger.pool)
        .await
        .map_err(|_| Error::Store)?;
    let row=sqlx::query("SELECT h.reservation_id,remote_tool,approval_id,consumed,job_status,r.state,alias,waiting,deployment,h.provider,h.model,origin,secret_ref,
               u.input_uncached,u.input_cached,u.output
        FROM celestia.response_handles h JOIN celestia.reservations r USING(org_id,project_id,reservation_id)
        LEFT JOIN celestia.usage_events u ON h.job_status IS NOT NULL AND r.state='posted'
          AND (u.org_id,u.project_id,u.reservation_id,u.event_id)=
              (h.org_id,h.project_id,h.reservation_id,h.reservation_id)
        WHERE h.response_id=$1 AND h.principal=$2 AND r.key_id=$3 AND r.task_id IS NOT DISTINCT FROM $4
          AND h.expires_at>now() ")
        .bind(id).bind(principal).bind(key).bind(task).fetch_optional(&mut *tx).await.map_err(|_|Error::Store)?;
    tx.commit().await.map_err(|_| Error::Store)?;
    Ok(row.map(|r| Handle {
        alias: r.get("alias"),
        remote: r.get("remote_tool"),
        approval: r.get("approval_id"),
        consumed: r.get("consumed"),
        reservation: r.get("reservation_id"),
        status: r.get("job_status"),
        posted: r.get::<&str, _>("state") == "posted",
        pending: r.get::<&str, _>("state") == "pending",
        usage: r
            .get::<Option<i64>, _>("input_uncached")
            .map(|uncached| TokenUsage {
                input_uncached: uncached as u64,
                input_cached: r.get::<i64, _>("input_cached") as u64,
                output: r.get::<i64, _>("output") as u64,
            }),
        waiting: r.get("waiting"),
        deployment: r.get("deployment"),
        provider: r.get("provider"),
        model: r.get("model"),
        origin: r.get("origin"),
        secret_ref: r.get("secret_ref"),
    }))
}

pub(super) struct Stored {
    pub id: String,
    pub remote: Option<String>,
    pub approval: Option<String>,
    pub status: Option<String>,
    pub waiting: Vec<String>,
}
impl Stored {
    pub fn parse(value: &Value) -> Result<Self> {
        let id = value["id"]
            .as_str()
            .filter(|s| gateway_llm::responses::response_id(s))
            .ok_or(Error::BadReply)?;
        let mut waiting = Vec::new();
        for item in value["output"].as_array().ok_or(Error::BadReply)? {
            if item["type"] == "function_call" {
                let call = item["call_id"].as_str().ok_or(Error::BadReply)?.to_owned();
                if waiting.len() >= 256 || waiting.contains(&call) {
                    return Err(Error::BadReply);
                }
                waiting.push(call);
            }
        }
        Ok(Self {
            id: id.into(),
            remote: None,
            approval: None,
            status: None,
            waiting,
        })
    }
    pub async fn save(
        self,
        ledger: &Ledger,
        reservation: Uuid,
        principal: &str,
        alias: &str,
        endpoint: &Endpoint,
    ) -> Result<()> {
        let b = &endpoint.config;
        let deployment = b.storage_deployment.ok_or(Error::Invalid)?;
        let mut tx = ledger
            .tenant
            .begin(&ledger.pool)
            .await
            .map_err(|_| Error::Store)?;
        sqlx::query("DELETE FROM celestia.response_handles WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Store)?;
        sqlx::query("INSERT INTO celestia.response_handles
            (org_id,project_id,response_id,reservation_id,principal,alias,deployment,provider,model,origin,secret_ref,waiting,job_status,remote_tool,approval_id)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)")
            .bind(ledger.tenant.org).bind(ledger.tenant.project).bind(self.id).bind(reservation).bind(principal)
            .bind(alias).bind(deployment).bind(&b.provider).bind(&b.model).bind(&b.origin).bind(&b.secret_ref)
            .bind(self.waiting).bind(self.status).bind(self.remote).bind(self.approval).execute(&mut *tx).await.map_err(|_|Error::Store)?;
        tx.commit().await.map_err(|_| Error::Store)
    }
}
