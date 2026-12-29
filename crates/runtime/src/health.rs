use axum::{Router, http::StatusCode, routing::get};

pub fn routes() -> Router {
    Router::new()
        .route("/livez", get(|| async { StatusCode::OK }))
        .route("/readyz", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
}
