//! Opt-in, same-origin administration. Only opaque cookies cross the browser boundary.
use crate::trusted::Destination;
use axum::{
    Json, Router,
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::{any, get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use gateway_control::{
    admin::{self, Management},
    config::publish::Registry,
    identity::roles::{IdentityProvider, Role, lookup},
    store::Tenant,
};
use gateway_runtime::{
    ports::{Scope, registry::Node},
    snapshot::Inventory,
};
use jsonwebtoken::{
    Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, decode_header, encode,
    get_current_timestamp as now,
    jwk::{JwkSet, KeyAlgorithm, PublicKeyUse},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

const SESSION: &str = "__Host-celestia";
const LOGIN: &str = "__Host-celestia-login";
const DENY: StatusCode = StatusCode::UNAUTHORIZED;
const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
type Reply = Result<Response, StatusCode>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    org: Uuid,
    project: Uuid,
    issuer: String,
    client_id: String,
    client_secret_file: PathBuf,
    origin: String,
    authorize_url: String,
    token_url: String,
    jwks_url: String,
    ca_file: PathBuf,
    session_seconds: u64,
    upstream_config: Option<PathBuf>,
    #[serde(default)]
    nodes: Vec<Target>,
    #[serde(default)]
    secrets: BTreeSet<String>,
    #[serde(default)]
    rates: BTreeSet<(String, String, String)>,
    #[serde(default)]
    backends: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: String,
    adapters: BTreeSet<String>,
    bindings: BTreeSet<String>,
}
struct Pending {
    state: String,
    nonce: String,
    verifier: String,
    expires: u64,
}
#[derive(Clone)]
struct Session {
    expires: u64,
    authorization: HeaderValue,
}
struct Login {
    origin: String,
    issuer: String,
    client_id: String,
    secret: String,
    authorize: Url,
    token: Destination,
    keys: Destination,
    sessions: Mutex<HashMap<String, Session>>,
    pending: Mutex<HashMap<String, Pending>>,
    pool: PgPool,
    tenant: Tenant,
    seconds: u64,
    signer: EncodingKey,
    admin: Router,
}
fn random() -> Result<String, StatusCode> {
    let mut buf = [0; 32];
    getrandom::fill(&mut buf).map_err(|_| BUSY)?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}
fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut values = headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .filter_map(|(k, v)| (k == name).then_some(v));
    let value = values.next()?;
    (values.next().is_none() && value.len() == 43).then(|| value.to_owned())
}
fn set_cookie(reply: &mut Response, key: &str, value: &str, age: u64) -> Result<(), StatusCode> {
    let raw = format!("{key}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={age}");
    reply
        .headers_mut()
        .append("set-cookie", HeaderValue::from_str(&raw).map_err(|_| BUSY)?);
    Ok(())
}
async fn begin(State(s): State<Arc<Login>>) -> Reply {
    let key = random()?;
    let pending = Pending {
        state: random()?,
        nonce: random()?,
        verifier: random()?,
        expires: now() + 300,
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier.as_bytes()));
    let mut url = s.authorize.clone();
    url.query_pairs_mut()
        .append_pair("scope", "openid")
        .append_pair("response_type", "code")
        .append_pair("client_id", &s.client_id)
        .append_pair("redirect_uri", &format!("{}/auth/callback", s.origin))
        .append_pair("state", &pending.state)
        .append_pair("nonce", &pending.nonce)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge);
    let mut map = s.pending.lock().map_err(|_| BUSY)?;
    map.retain(|_, v| v.expires > now());
    if map.len() >= 1024 {
        return Err(BUSY);
    }
    map.insert(key.clone(), pending);
    let mut response = Redirect::to(url.as_str()).into_response();
    set_cookie(&mut response, LOGIN, &key, 300)?;
    Ok(response)
}
#[derive(Deserialize)]
struct Callback {
    code: String,
    state: String,
    iss: Option<String>,
}
#[derive(Deserialize)]
struct Claims {
    sub: String,
    nonce: String,
    iat: u64,
    exp: u64,
    aud: String,
    azp: Option<String>,
}
impl Login {
    async fn exchange(&self, code: &str, pending: &Pending) -> Result<Claims, StatusCode> {
        let payload = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("client_id", &self.client_id)
            .append_pair("client_secret", &self.secret)
            .append_pair("redirect_uri", &format!("{}/auth/callback", self.origin))
            .append_pair("code_verifier", &pending.verifier)
            .finish();
        let request = Request::post("/")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(Body::from(payload))
            .map_err(|_| BUSY)?;
        let (status, body) = self
            .token
            .exchange(request, 65536)
            .await
            .map_err(|_| BUSY)?;
        if status != StatusCode::OK {
            return Err(DENY);
        }
        let response: Value = serde_json::from_slice(&body).map_err(|_| DENY)?;
        let token = response["id_token"].as_str().ok_or(DENY)?;
        let header = decode_header(token).map_err(|_| DENY)?;
        if header.alg != Algorithm::RS256 {
            return Err(DENY);
        }
        let kid = header.kid.filter(|id| !id.is_empty()).ok_or(DENY)?;
        let request = Request::get("/")
            .header("accept", "application/json")
            .body(Body::empty())
            .map_err(|_| BUSY)?;
        let (status, body) = self
            .keys
            .exchange(request, 262144)
            .await
            .map_err(|_| BUSY)?;
        if status != StatusCode::OK {
            return Err(BUSY);
        }
        let keys: JwkSet = serde_json::from_slice(&body).map_err(|_| DENY)?;
        let mut matches = keys
            .keys
            .iter()
            .filter(|j| j.common.key_id.as_ref() == Some(&kid));
        let jwk = matches.next().ok_or(DENY)?;
        if matches.next().is_some()
            || jwk
                .common
                .key_algorithm
                .is_some_and(|a| a != KeyAlgorithm::RS256)
            || jwk
                .common
                .public_key_use
                .as_ref()
                .is_some_and(|u| *u != PublicKeyUse::Signature)
        {
            return Err(DENY);
        }
        let key = DecodingKey::from_jwk(jwk).map_err(|_| DENY)?;
        let mut rules = Validation::new(Algorithm::RS256);
        rules.set_issuer(&[&self.issuer]);
        rules.set_audience(&[&self.client_id]);
        rules.set_required_spec_claims(&["iss", "sub", "aud", "exp"]);
        rules.leeway = 0;
        rules.validate_nbf = true;
        let c = decode::<Claims>(token, &key, &rules)
            .map_err(|_| DENY)?
            .claims;
        if c.nonce != pending.nonce
            || c.sub.is_empty()
            || c.iat > now()
            || c.exp <= now()
            || c.aud != self.client_id
            || c.azp.as_ref().is_some_and(|id| *id != self.client_id)
        {
            return Err(DENY);
        }
        Ok(c)
    }
    fn session(&self, h: &HeaderMap) -> Result<Session, StatusCode> {
        let mut map = self.sessions.lock().map_err(|_| BUSY)?;
        map.retain(|_, v| v.expires > now());
        map.get(&cookie(h, SESSION).ok_or(DENY)?)
            .cloned()
            .ok_or(DENY)
    }
    fn same_origin(&self, h: &HeaderMap) -> Result<(), StatusCode> {
        if h.get("origin").and_then(|o| o.to_str().ok()) != Some(self.origin.as_str()) {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(())
    }
}

async fn callback(
    State(s): State<Arc<Login>>,
    h: HeaderMap,
    Query(query): Query<Callback>,
) -> Reply {
    let browser = cookie(&h, LOGIN).ok_or(DENY)?;
    let pending = s
        .pending
        .lock()
        .map_err(|_| BUSY)?
        .remove(&browser)
        .ok_or(DENY)?;
    if query.state != pending.state
        || pending.expires <= now()
        || query.iss.is_some_and(|iss| iss != s.issuer)
        || query.code.is_empty()
        || query.code.len() > 4096
    {
        return Err(DENY);
    }
    let claims = s.exchange(&query.code, &pending).await?;
    if lookup(&s.pool, s.tenant, &claims.sub)
        .await
        .map_err(|_| BUSY)?
        .is_none_or(|(_, r)| r == Role::Service)
    {
        return Err(StatusCode::FORBIDDEN);
    }
    // No provider credential is retained. An ephemeral process-only signature lets
    // the existing admin handler check subject, expiry and live grants on every request.
    let start = now();
    let expires = claims.exp.min(start + s.seconds);
    if expires <= start {
        return Err(DENY);
    }
    let token=encode(&Header::default(),&json!({"iss":"urn:celestia:session","aud":"management","sub":claims.sub,"iat":start,"exp":expires}),&s.signer).map_err(|_|BUSY)?;
    let mut authorization = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| DENY)?;
    authorization.set_sensitive(true);
    let id = random()?;
    let mut map = s.sessions.lock().map_err(|_| BUSY)?;
    map.retain(|_, v| v.expires > start);
    if let Some(old) = cookie(&h, SESSION) {
        map.remove(&old);
    }
    if map.len() >= 4096 {
        return Err(BUSY);
    }
    map.insert(
        id.clone(),
        Session {
            expires,
            authorization,
        },
    );
    let mut response = Redirect::to("/").into_response();
    set_cookie(&mut response, LOGIN, "", 0)?;
    set_cookie(&mut response, SESSION, &id, expires - start)?;
    Ok(response)
}
async fn session(State(s): State<Arc<Login>>, h: HeaderMap) -> Reply {
    let remaining = s.session(&h)?.expires.saturating_sub(now());
    Ok(
        Json(json!({"org":s.tenant.org,"project":s.tenant.project,"remaining":remaining}))
            .into_response(),
    )
}
async fn logout(State(s): State<Arc<Login>>, h: HeaderMap) -> Reply {
    s.same_origin(&h)?;
    if let Some(key) = cookie(&h, SESSION) {
        s.sessions.lock().map_err(|_| BUSY)?.remove(&key);
    }
    if let Some(key) = cookie(&h, LOGIN) {
        s.pending.lock().map_err(|_| BUSY)?.remove(&key);
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(&mut response, SESSION, "", 0)?;
    set_cookie(&mut response, LOGIN, "", 0)?;
    Ok(response)
}
async fn management(State(s): State<Arc<Login>>, mut req: Request<Body>) -> Reply {
    if req.method() != Method::GET {
        s.same_origin(req.headers())?;
    }
    let session = s.session(req.headers())?;
    req.headers_mut()
        .insert("authorization", session.authorization);
    req.headers_mut().remove("cookie");
    // Dispatch through a separate router without leaking wildcard path captures.
    req.extensions_mut().clear();
    Ok(s.admin.clone().oneshot(req).await.unwrap())
}

pub fn router(pool: PgPool, settings: &[u8]) -> Result<Router, &'static str> {
    let c: Config = serde_json::from_slice(settings).map_err(|_| "invalid settings")?;
    let parse = |raw: &str| {
        let url = Url::parse(raw).map_err(|_| "invalid URL")?;
        if url.scheme() != "https"
            || raw.contains(['@', '#', '?', '\\'])
            || url.host_str().is_none()
        {
            return Err("invalid URL");
        }
        Ok(url)
    };
    let authorize = parse(&c.authorize_url)?;
    parse(&c.issuer)?;
    if parse(&c.origin)?.origin().ascii_serialization() != c.origin
        || c.client_id.is_empty()
        || !(1..=28800).contains(&c.session_seconds)
    {
        return Err("invalid session scope");
    }
    let secret = std::fs::read_to_string(c.client_secret_file)
        .map_err(|_| "missing client secret")?
        .trim_end_matches(['\n', '\r'])
        .to_owned();
    if secret.is_empty() || secret.len() > 4096 || secret.chars().any(char::is_control) {
        return Err("invalid client secret");
    }
    let tenant = Tenant {
        org: c.org,
        project: c.project,
    };
    let nodes = c
        .nodes
        .into_iter()
        .map(|n| {
            (
                n.id.clone(),
                Node {
                    id: n.id,
                    adapters: n.adapters,
                    bindings: n.bindings,
                    scope: Scope {
                        org_id: c.org.to_string(),
                        project_id: c.project.to_string(),
                    },
                },
            )
        })
        .collect();
    let inventory = Inventory {
        nodes,
        secrets: c.secrets,
        rates: c.rates,
        backends: c.backends,
    };
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "no randomness")?;
    let admin = admin::routes(Arc::new(Management {
        registry: Registry {
            pool: pool.clone(),
            tenant,
            inventory,
        },
        idp: IdentityProvider::new(
            "urn:celestia:session",
            "management",
            DecodingKey::from_secret(&key).map_err(|_| "invalid key")?,
            Algorithm::HS256,
        ),
    }));
    let admin = if let Some(path) = c.upstream_config {
        admin.layer(axum::Extension(crate::upstream::managed::access(
            &path, tenant,
        )?))
    } else {
        admin
    };
    let shared = Arc::new(Login {
        origin: c.origin,
        issuer: c.issuer,
        client_id: c.client_id,
        secret,
        authorize,
        token: Destination::new(&c.token_url, &c.ca_file)?,
        keys: Destination::new(&c.jwks_url, &c.ca_file)?,
        sessions: Default::default(),
        pending: Default::default(),
        pool,
        tenant,
        seconds: c.session_seconds,
        signer: EncodingKey::from_secret(&key).map_err(|_| "invalid key")?,
        admin,
    });
    Ok(Router::new()
        .route("/auth/login", get(begin))
        .route("/auth/callback", get(callback))
        .route("/auth/session", get(session))
        .route("/auth/logout", post(logout))
        .route("/admin/v1/{*path}", any(management))
        .with_state(shared)
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response
                    .headers_mut()
                    .insert("cache-control", HeaderValue::from_static("no-store"));
                response
                    .headers_mut()
                    .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                response
            },
        )))
}

#[tokio::main]
pub async fn start() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let settings = std::fs::read(std::env::var("CELESTIA_OIDC_CONFIG")?)?;
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let index = tokio::fs::read_to_string("dashboard/index.html")
        .await?
        .replace(
            "<head>",
            "<head><meta name=\"celestia-auth\" content=\"oidc\">",
        );
    let app=router(pool,&settings)?
        .route("/",get(move||async move{([("content-type","text/html; charset=utf-8"),("content-security-policy","default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'")],index)}))
        .route("/assets/{file}",get(crate::single::asset))
        .layer(tower::limit::ConcurrencyLimitLayer::new(32));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8081").await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(gateway_runtime::shutdown::listen()?)
        .await?;
    Ok(())
}
