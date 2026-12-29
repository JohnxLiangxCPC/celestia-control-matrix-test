//! Start a scoped transaction on a pool authenticated as celestia_app.
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Tenant {
    pub org: Uuid,
    pub project: Uuid,
}

impl Tenant {
    pub async fn begin(self, pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = pool.begin().await?;
        // The third set_config argument is equivalent to SET LOCAL.
        sqlx::query(
            "SELECT set_config('celestia.org_id', $1, true),
                    set_config('celestia.project_id', $2, true)",
        )
        .bind(self.org.to_string())
        .bind(self.project.to_string())
        .execute(&mut *tx)
        .await?;
        Ok(tx)
    }
}

/// Names are safe to reuse only within the same project. Authorization is checked
/// by the caller on each request and never memoized here.
#[derive(Default)]
pub struct ProjectNames(std::collections::HashMap<Tenant, String>);

impl ProjectNames {
    pub async fn resolve(
        &mut self,
        pool: &PgPool,
        tenant: Tenant,
        requested: Uuid,
    ) -> Result<Option<&str>, sqlx::Error> {
        if tenant.project != requested {
            return Ok(None);
        }
        if let std::collections::hash_map::Entry::Vacant(entry) = self.0.entry(tenant) {
            let mut tx = tenant.begin(pool).await?;
            let name: Option<String> =
                sqlx::query_scalar("SELECT name FROM celestia.projects WHERE project_id=$1")
                    .bind(requested)
                    .fetch_optional(&mut *tx)
                    .await?;
            tx.commit().await?;
            if let Some(name) = name {
                entry.insert(name);
            }
        }
        Ok(self.0.get(&tenant).map(String::as_str))
    }
}
pub mod operations;
pub mod tasks;
