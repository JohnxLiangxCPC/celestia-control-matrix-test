//! Mount only on the authenticated private listener.
use crate::identity::keys::{Failure, KeyService};
use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use gateway_contracts::ExecutionContext;
use gateway_runtime::ports::Clock;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
struct Request {
    credentials: String,
    action: String,
    resource: String,
}

pub fn routes<C: Clock + Send + Sync + 'static>(service: Arc<KeyService<C>>) -> Router {
    Router::new()
        .route("/internal/v1/authorize", post(authorize::<C>))
        .with_state(service)
}

async fn authorize<C: Clock + Send + Sync + 'static>(
    State(service): State<Arc<KeyService<C>>>,
    Json(input): Json<Request>,
) -> Result<Json<ExecutionContext>, StatusCode> {
    service
        .authorize(&input.credentials, &input.action, &input.resource)
        .await
        .map(Json)
        .map_err(|e| match e {
            Failure::Unauthorized => StatusCode::UNAUTHORIZED,
            Failure::Forbidden => StatusCode::FORBIDDEN,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })
}

/// Resolve the requested project against the verified context before dispatch.
/// Invisible and missing resources have the same response.
pub async fn with_project<T>(
    pool: &sqlx::PgPool,
    names: &mut crate::store::ProjectNames,
    context: &ExecutionContext,
    requested: uuid::Uuid,
    dispatch: impl FnOnce(&str) -> T,
) -> Result<T, StatusCode> {
    let tenant = crate::store::Tenant {
        org: context
            .scope
            .org_id
            .parse()
            .map_err(|_| StatusCode::UNAUTHORIZED)?,
        project: context
            .scope
            .project_id
            .parse()
            .map_err(|_| StatusCode::UNAUTHORIZED)?,
    };
    let name = names
        .resolve(pool, tenant, requested)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(dispatch(name))
}
