//! The fixture signs fresh test identities with ephemeral keys. No external IdP is used.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
    response::Response,
};
use gateway_control::store::Tenant;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use url::Url;

async fn request(
    app: &Router,
    path: &str,
    cookie: &str,
    origin: Option<&str>,
    status: u16,
) -> Response {
    let mut r = Request::builder().uri(path).header("cookie", cookie);
    if let Some(site) = origin {
        r = r.method("POST").header("origin", site)
    }
    let response = app
        .clone()
        .oneshot(r.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), status, "OIDC response status");
    response
}
fn cookie(response: &Response) -> String {
    let raw = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .next_back()
        .unwrap()
        .to_str()
        .unwrap();
    assert!(raw.contains("Secure; HttpOnly; SameSite=Lax"));
    raw.split(';').next().unwrap().to_string()
}
async fn redirect(app: &Router, kind: &str) -> (String, String) {
    let response = request(app, "/auth/login", "", None, 303).await;
    let url = Url::parse(response.headers()["location"].to_str().unwrap()).unwrap();
    let field = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .unwrap()
            .1
            .into_owned()
    };
    assert_eq!(field("code_challenge_method"), "S256");
    let path = format!(
        "/auth/callback?code={kind}.{}.{}&state={}",
        field("nonce"),
        field("code_challenge"),
        field("state")
    );
    (path, cookie(&response))
}

pub async fn check(pool: &PgPool, scope: Tenant, binding: &Value) {
    let identity = binding["origin"].as_str().unwrap();
    let mut cfg = json!({"org":scope.org,"project":scope.project,"issuer":identity,"client_id":"client",
        "authorize_url":format!("{identity}/authorize"),"jwks_url":format!("{identity}/keys"),"token_url":format!("{identity}/token"),
        "ca_file":binding["ca_file"],"client_secret_file":binding["key_file"],"origin":"https://dashboard.invalid","session_seconds":600});
    let app = gateway::oidc::router(pool.clone(), cfg.to_string().as_bytes()).unwrap();
    let (path, key) = redirect(&app, "ok").await;
    request(&app, &path, "", None, 401).await;
    request(&app, &format!("{path}bad"), &key, None, 401).await;
    request(&app, &path, &key, None, 401).await;
    for kind in ["expired", "wrongnonce", "signature", "unknown"] {
        let (path, key) = redirect(&app, kind).await;
        request(
            &app,
            &path,
            &key,
            None,
            if kind == "unknown" { 403 } else { 401 },
        )
        .await;
    }
    for kind in ["ok", "rotate"] {
        let (path, key) = redirect(&app, kind).await;
        let response = request(&app, &path, &key, None, 303).await;
        let session = cookie(&response);
        request(&app, &path, &key, None, 401).await;
        request(&app, "/auth/session", &session, None, 200).await;
        let info = request(
            &app,
            &format!(
                "/admin/v1/orgs/{}/projects/{}/session",
                scope.org, scope.project
            ),
            &session,
            None,
            200,
        )
        .await;
        let json: Value =
            serde_json::from_slice(&to_bytes(info.into_body(), 16384).await.unwrap()).unwrap();
        assert_eq!(json["role"], "Owner");
        request(
            &app,
            "/auth/logout",
            &session,
            Some("https://untrusted.invalid"),
            403,
        )
        .await;
        request(
            &app,
            "/auth/logout",
            &session,
            Some("https://dashboard.invalid"),
            204,
        )
        .await;
        request(&app, "/auth/session", &session, None, 401).await;
    }
    cfg["session_seconds"] = json!(1);
    let app = gateway::oidc::router(pool.clone(), cfg.to_string().as_bytes()).unwrap();
    let (path, key) = redirect(&app, "ok").await;
    let session = cookie(&request(&app, &path, &key, None, 303).await);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    request(&app, "/auth/session", &session, None, 401).await;
}
