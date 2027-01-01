//! Management routes for a single registered project. The caller cannot override
//! the configured scope through a header, path parameter or JSON body.
mod lists;
mod reconciliation;
mod writes;
use crate::{
    config::publish::Registry,
    identity::roles::{IdentityProvider, Permission, Role, lookup},
    store::Tenant,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

type ProviderReply = std::pin::Pin<
    Box<dyn std::future::Future<Output = std::result::Result<Value, StatusCode>> + Send>,
>;
type ProviderHandler = dyn Fn(Option<(Value, i64)>) -> ProviderReply + Send + Sync;
#[derive(Clone)]
pub struct ProviderAccess(pub Arc<ProviderHandler>);

pub struct Management {
    pub idp: IdentityProvider,
    pub registry: Registry,
}

pub fn routes(state: Arc<Management>) -> Router {
    Router::new()
        .route("/admin/v1/orgs/{org}/{*resource}", any(handle))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(state)
}

#[derive(Debug)]
struct Error(StatusCode);
type Result<T> = std::result::Result<T, Error>;
const DENIED: Error = Error(StatusCode::FORBIDDEN);
const MISSING: Error = Error(StatusCode::NOT_FOUND);
const INVALID: Error = Error(StatusCode::UNPROCESSABLE_ENTITY);
const STALE: Error = Error(StatusCode::PRECONDITION_FAILED);
const UNAUTH: Error = Error(StatusCode::UNAUTHORIZED);

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        if e.as_database_error()
            .is_some_and(|d| d.is_unique_violation())
        {
            Self(StatusCode::CONFLICT)
        } else {
            Self(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.0;
        let code = match status.as_u16() {
            401 => "unauthorized",
            403 => "forbidden",
            404 => "not_found",
            409 => "conflict",
            412 => "version_mismatch",
            422 => "invalid_content",
            _ => "unavailable",
        };
        (status,Json(json!({"error":{"code":code,"message":status.canonical_reason(),"request_id":Uuid::new_v4().to_string(),"retryable":status.is_server_error()}}))).into_response()
    }
}

#[derive(Deserialize, Default)]
struct Page {
    filter: Option<String>,
    after: Option<Uuid>,
    cursor: Option<u32>,
    limit: Option<u16>,
    since: Option<i64>,
    until: Option<i64>,
}
struct Session<'a> {
    state: &'a Management,
    scope: Tenant,
    actor: Uuid,
    role: Role,
    providers: Option<axum::Extension<ProviderAccess>>,
}
impl Session<'_> {
    fn require(&self, permission: Permission) -> Result<()> {
        self.role.permits(permission).then_some(()).ok_or(DENIED)
    }
}
fn uuid(s: &str) -> Result<Uuid> {
    s.parse().map_err(|_| INVALID)
}
fn string<'a>(body: &'a Value, key: &str) -> Result<&'a str> {
    body[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
        .ok_or(INVALID)
}
fn version(headers: &HeaderMap) -> Result<i64> {
    headers
        .get("if-match")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix('"')?.strip_suffix('"')?.parse().ok())
        .filter(|v| *v >= 0)
        .ok_or(STALE)
}
async fn handle(
    State(state): State<Arc<Management>>,
    Path((org, path)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    Query(page): Query<Page>,
    providers: Option<axum::Extension<ProviderAccess>>,
    body: Bytes,
) -> Result<Response> {
    let token = headers
        .get("authorization")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(UNAUTH)?;
    let subject = state.idp.verify(token).ok_or(UNAUTH)?;
    let scope = state.registry.tenant;
    if uuid(&org)? != scope.org {
        return Err(MISSING);
    }
    let segments: Vec<_> = path.split('/').collect();
    let parts = match segments.as_slice() {
        ["projects", project, tail @ ..] if uuid(project)? == scope.project => tail,
        ["members", ..] | ["projects"] => &segments,
        _ => return Err(MISSING),
    };
    let (actor, role) = lookup(&state.registry.pool, scope, &subject)
        .await?
        .ok_or(DENIED)?;
    if role == Role::Service {
        return Err(DENIED);
    }
    let session = Session {
        state: &state,
        scope,
        actor,
        role,
        providers,
    };
    let response = if method == Method::GET {
        if parts == ["provider-access"] {
            session.require(Permission::Members)?;
            match session.providers {
                Some(axum::Extension(access)) => (access.0)(None).await.map_err(Error)?,
                None => json!({"data":[]}),
            }
        } else {
            session.list(parts, page).await?
        }
    } else if method == Method::POST || method == Method::PATCH {
        let input: Value = serde_json::from_slice(&body).map_err(|_| INVALID)?;
        session.write(&method, parts, &input, &headers).await?
    } else {
        return Err(MISSING);
    };
    Ok(([("cache-control", "no-store")], Json(response)).into_response())
}

const KINDS: [&str; 7] = [
    "providers",
    "models",
    "routes",
    "mcp-servers",
    "agents",
    "policies",
    "budgets",
];
