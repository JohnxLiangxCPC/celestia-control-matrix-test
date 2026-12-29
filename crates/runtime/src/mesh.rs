//! Mutually authenticated cluster transport. Only registered client leaves can reach private RPCs.
use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, sync::Arc, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        self,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::WebPkiClientVerifier,
    },
};
pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;
pub const PROJECT: &str = "aaaaaaaa-0000-0000-0000-000000000000";
pub const NODES: [&str; 6] = ["llm-1", "llm-2", "mcp-1", "mcp-2", "agent-1", "agent-2"];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer(String);
impl Peer {
    pub fn name(&self) -> &str {
        &self.0
    }
    pub fn role(&self) -> &str {
        self.0.split_once('-').unwrap().0
    }
    pub fn permits(&self, action: &str) -> bool {
        matches!(
            (self.role(), action),
            ("llm", "model" | "reservations" | "usage-events")
                | ("mcp", "tool" | "operations")
                | ("agent", "agent" | "tasks" | "delegations")
        )
    }
}
fn roster(text: &str) -> Result<BTreeMap<String, Peer>> {
    let mut allowed = BTreeMap::new();
    for line in text.lines() {
        let (hash, name) = line.split_once(' ').ok_or("invalid roster")?;
        if hash.len() != 64
            || !hash.bytes().all(|x| x.is_ascii_hexdigit())
            || !NODES.contains(&name)
            || allowed.values().any(|p: &Peer| p.name() == name)
            || allowed
                .insert(hash.to_lowercase(), Peer(name.into()))
                .is_some()
        {
            return Err("invalid or duplicate registration".into());
        }
    }
    if allowed.len() != NODES.len() {
        return Err("incomplete registration".into());
    }
    Ok(allowed)
}
fn roots() -> Result<rustls::RootCertStore> {
    let mut root = rustls::RootCertStore::empty();
    root.add(CertificateDer::from_pem_file("/identity/ca.pem")?)?;
    Ok(root)
}
fn leaf() -> Result<Vec<CertificateDer<'static>>> {
    Ok(vec![CertificateDer::from_pem_file("/identity/cert.pem")?])
}
fn key() -> Result<PrivateKeyDer<'static>> {
    Ok(PrivateKeyDer::from_pem_file("/identity/key.pem")?)
}
pub async fn listen(router: Router) -> Result<()> {
    let registered = Arc::new(roster(&fs::read_to_string("/identity/roster")?)?);
    let verifier = WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots()?),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .build()?;
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_client_cert_verifier(verifier)
    .with_single_cert(leaf()?, key()?)?;
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("0.0.0.0:8082").await?;
    let slots = Arc::new(Semaphore::new(256));
    let shutdown = crate::shutdown::listen()?;
    tokio::pin!(shutdown);
    loop {
        let opened =
            tokio::select! {_= &mut shutdown=>break, incoming=listener.accept()=>incoming?};
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let (stream, _) = opened;
        let (tls, allowed, app) = (acceptor.clone(), registered.clone(), router.clone());
        tokio::spawn(async move {
            let _guard = permit;
            let Ok(Ok(stream)) = timeout(Duration::from_secs(3), tls.accept(stream)).await else {
                return;
            };
            let Some(cert) = stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
            else {
                return;
            };
            let hash = format!("{:x}", Sha256::digest(cert.as_ref()));
            let Some(node) = allowed.get(&hash) else {
                return;
            };
            let app = app.layer(Extension(node.clone()));
            let connection = hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app));
            let _ = timeout(Duration::from_secs(15), connection).await;
        });
    }
    let _ = timeout(Duration::from_secs(16), slots.acquire_many(256)).await;
    Ok(())
}

#[derive(Clone)]
pub struct Client {
    pub node: String,
    connector: TlsConnector,
}
impl Client {
    pub fn load(role: &str) -> Result<Self> {
        let node = std::env::var("CELESTIA_NODE")?;
        if !NODES.contains(&node.as_str()) || !node.starts_with(&format!("{role}-")) {
            return Err("invalid service identity".into());
        }
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots()?)
        .with_client_auth_cert(leaf()?, key()?)?;
        Ok(Self {
            node,
            connector: TlsConnector::from(Arc::new(tls)),
        })
    }
    pub async fn rpc(
        &self,
        method: Method,
        path: &str,
        input: Value,
    ) -> std::result::Result<Value, StatusCode> {
        self.rpc_with_tag(method, path, input, None).await
    }
    pub(crate) async fn rpc_with_tag(
        &self,
        method: Method,
        path: &str,
        input: Value,
        tag: Option<&str>,
    ) -> std::result::Result<Value, StatusCode> {
        let failed = StatusCode::SERVICE_UNAVAILABLE;
        if !path.starts_with("/internal/v1/") {
            return Err(failed);
        }
        let controls = if self.node.ends_with("-2") {
            ["control-2", "control-1"]
        } else {
            ["control-1", "control-2"]
        };
        for host in controls {
            let connect = async {
                let stream = TcpStream::connect((host, 8082)).await?;
                stream.set_nodelay(true)?;
                let secure = self.connector.connect(host.try_into()?, stream).await?;
                let (sender, conn) =
                    hyper::client::conn::http1::handshake(TokioIo::new(secure)).await?;
                tokio::spawn(async move {
                    let _ = conn.await;
                });
                Ok::<_, Error>(sender)
            };
            let Ok(Ok(mut sender)) = timeout(Duration::from_secs(2), connect).await else {
                continue;
            };
            // No peer fallback after sending a byte of an application request.
            let body = if input.is_null() {
                Body::empty()
            } else {
                Body::from(input.to_string())
            };
            let mut request = Request::builder()
                .method(method.clone())
                .uri(path)
                .header("host", host)
                .header("content-type", "application/json");
            if let Some(digest) = tag {
                request = request.header("if-none-match", format!("\"{digest}\""));
            }
            let request = request.body(body).map_err(|_| failed)?;
            return timeout(Duration::from_secs(10), async {
                let reply = sender.send_request(request).await.map_err(|_| failed)?;
                if reply.status() == StatusCode::NOT_MODIFIED {
                    return Ok(Value::Null);
                }
                if !reply.status().is_success() {
                    return Err(reply.status());
                }
                let bytes = to_bytes(Body::new(reply.into_body()), 1024 * 1024)
                    .await
                    .map_err(|_| failed)?;
                serde_json::from_slice(&bytes).map_err(|_| failed)
            })
            .await
            .map_err(|_| failed)?;
        }
        Err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pin_unique_fingerprints_and_limit_grants() {
        let entries = NODES
            .iter()
            .enumerate()
            .map(|(i, n)| format!("{i:064x} {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let peers = roster(&entries).unwrap();
        for peer in peers.values() {
            assert_eq!(peer.permits("usage-events"), peer.role() == "llm");
            assert_eq!(peer.permits("operations"), peer.role() == "mcp");
            assert_eq!(peer.permits("tasks"), peer.role() == "agent");
            assert!(!peer.permits("admin"));
        }
        assert!(roster(&entries.replace("mcp-2", "mcp-1")).is_err());
        assert!(roster(&entries.replace("agent-1", "control-1")).is_err());
        assert!(roster(&entries.replace(&format!("{:064x}", 1), &format!("{:064x}", 0))).is_err());
        assert!(roster("").is_err());
    }
}
