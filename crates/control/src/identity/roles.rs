//! A verified subject maps to database memberships. JWT role assertions are ignored.
use crate::store::Tenant;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

pub struct IdentityProvider {
    key: DecodingKey,
    rules: Validation,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    iat: u64,
    exp: u64,
}

impl IdentityProvider {
    pub fn new(issuer: &str, audience: &str, key: DecodingKey, algorithm: Algorithm) -> Self {
        let mut rules = Validation::new(algorithm);
        rules.set_issuer(&[issuer]);
        rules.set_audience(&[audience]);
        rules.set_required_spec_claims(&["iss", "aud", "exp", "sub"]);
        rules.validate_nbf = true;
        rules.leeway = 0;
        Self { key, rules }
    }

    pub fn verify(&self, token: &str) -> Option<String> {
        let claims = decode::<Claims>(token, &self.key, &self.rules).ok()?.claims;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        (!claims.sub.is_empty() && claims.iat <= now && claims.exp > now && claims.iat < claims.exp)
            .then_some(claims.sub)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Owner,
    Admin,
    Developer,
    Auditor,
    Service,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Permission {
    Members,
    Keys,
    Drafts,
    Publish,
    Budgets,
    Audit,
    Use,
    OwnTasks,
    Approve,
}

impl Role {
    pub fn permits(self, action: Permission) -> bool {
        use Permission::*;
        match self {
            Self::Owner => true,
            Self::Admin => matches!(action, Keys | Drafts | Audit | Use | OwnTasks),
            Self::Developer => matches!(action, Use | OwnTasks),
            Self::Auditor => action == Audit,
            Self::Service => action == Use,
        }
    }
}

pub async fn lookup(
    pool: &PgPool,
    scope: Tenant,
    subject: &str,
) -> Result<Option<(Uuid, Role)>, sqlx::Error> {
    let mut tx = scope.begin(pool).await?;
    let row:Option<(Uuid,String)>=sqlx::query_as("SELECT m.user_id,
        CASE WHEN m.is_owner THEN 'owner' ELSE r.role END
        FROM celestia.memberships m JOIN celestia.users u USING (org_id,user_id)
        LEFT JOIN celestia.role_bindings r USING (org_id,user_id)
        WHERE u.subject=$1 AND (m.is_owner OR r.role IS NOT NULL)
        ORDER BY CASE r.role WHEN 'admin' THEN 1 WHEN 'developer' THEN 2 WHEN 'auditor' THEN 3 ELSE 4 END LIMIT 1")
        .bind(subject).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(row.map(|(id, r)| {
        (
            id,
            match r.as_str() {
                "owner" => Role::Owner,
                "admin" => Role::Admin,
                "developer" => Role::Developer,
                "auditor" => Role::Auditor,
                _ => Role::Service,
            },
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{EncodingKey, Header, encode};
    use serde_json::json;

    #[test]
    fn verify_test_issuer_and_ignore_asserted_admin_roles() {
        let mut key = [0; 32];
        getrandom::fill(&mut key).unwrap();
        let provider = IdentityProvider::new(
            "https://id.invalid",
            "celestia",
            DecodingKey::from_secret(&key).unwrap(),
            Algorithm::HS256,
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for subject in ["owner", "developer", "auditor"] {
            let mut claims = json!({"iss":"https://id.invalid","aud":"celestia","sub":subject,"iat":now,"exp":now+90,"role":"owner"});
            let sign = |c: &serde_json::Value| {
                encode(
                    &Header::default(),
                    c,
                    &EncodingKey::from_secret(&key).unwrap(),
                )
                .unwrap()
            };
            assert_eq!(provider.verify(&sign(&claims)).as_deref(), Some(subject));
            for (field, value) in [
                ("aud", json!("wrong")),
                ("iss", json!("wrong")),
                ("exp", json!(now - 1)),
                ("nbf", json!(now + 60)),
            ] {
                let prior = claims[field].clone();
                claims[field] = value;
                assert!(provider.verify(&sign(&claims)).is_none());
                if prior.is_null() {
                    claims.as_object_mut().unwrap().remove(field);
                } else {
                    claims[field] = prior;
                }
            }
        }
        assert!(!Role::Developer.permits(Permission::Publish));
        assert!(!Role::Auditor.permits(Permission::Use));
        assert!(!Role::Admin.permits(Permission::Budgets));
        assert!(Role::Owner.permits(Permission::Members));
    }
}
