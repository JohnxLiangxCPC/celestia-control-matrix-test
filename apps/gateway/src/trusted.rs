//! Direct HTTPS to an operator-owned destination. No caller-selected host, proxy,
//! automatic retry, redirect following or unbounded response.
use axum::{
    body::{Body, to_bytes},
    http::{HeaderValue, Request, StatusCode, Uri},
};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        self, RootCertStore,
        pki_types::{CertificateDer, ServerName, pem::PemObject},
    },
};

pub(crate) struct Destination {
    uri: Uri,
    name: ServerName<'static>,
    connector: TlsConnector,
}
impl Destination {
    pub fn new(target: &str, ca: &Path) -> Result<Self, &'static str> {
        let uri: Uri = target.parse().map_err(|_| "invalid destination")?;
        if uri.scheme_str() != Some("https")
            || target.contains(['@', '#', '?', '\\'])
            || uri.authority().is_none()
        {
            return Err("invalid destination");
        }
        let name = ServerName::try_from(uri.host().ok_or("missing host")?.to_owned())
            .map_err(|_| "invalid host")?;
        let mut roots = RootCertStore::empty();
        for cert in CertificateDer::pem_file_iter(ca).map_err(|_| "missing CA")? {
            roots
                .add(cert.map_err(|_| "invalid CA")?)
                .map_err(|_| "invalid CA")?;
        }
        if roots.is_empty() {
            return Err("empty CA");
        }
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| "invalid TLS configuration")?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(Self {
            uri,
            name,
            connector: TlsConnector::from(Arc::new(tls)),
        })
    }
    pub async fn exchange(
        &self,
        mut request: Request<Body>,
        limit: usize,
    ) -> Result<(StatusCode, Vec<u8>), &'static str> {
        timeout(Duration::from_secs(5), async {
            let tcp = TcpStream::connect((
                self.uri.host().ok_or("transport")?,
                self.uri.port_u16().unwrap_or(443),
            ))
            .await
            .map_err(|_| "transport")?;
            let socket = self
                .connector
                .connect(self.name.clone(), tcp)
                .await
                .map_err(|_| "transport")?;
            let (mut client, connection) = http1::handshake(TokioIo::new(socket))
                .await
                .map_err(|_| "transport")?;
            tokio::spawn(async move {
                let _ = connection.await;
            });
            *request.uri_mut() = self.uri.path().parse().map_err(|_| "transport")?;
            request.headers_mut().insert(
                "host",
                HeaderValue::from_str(self.uri.authority().ok_or("transport")?.as_str())
                    .map_err(|_| "transport")?,
            );
            request
                .headers_mut()
                .insert("connection", HeaderValue::from_static("close"));
            let reply = client
                .send_request(request)
                .await
                .map_err(|_| "transport")?;
            let status = reply.status();
            let data = if limit > 0 {
                to_bytes(Body::new(reply.into_body()), limit)
                    .await
                    .map_err(|_| "transport")?
                    .to_vec()
            } else {
                Vec::new()
            };
            Ok((status, data))
        })
        .await
        .map_err(|_| "timeout")?
    }
}
