//! HTTP/1.1 exchanges over directly verified TLS connections.
//! No redirects, proxy environment, caller-supplied headers or automatic retries.
use super::{
    Binding, Error, Result,
    pool::{Pool, Socket},
};
use axum::{
    body::Body,
    http::{HeaderValue, Request, Uri},
};
use gateway_llm::providers::responses::Format;
use hyper::{body::Incoming, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    rustls::{
        self, RootCertStore,
        pki_types::{CertificateDer, ServerName, pem::PemObject},
    },
};

pub(crate) struct Endpoint {
    pub(super) config: Binding,
    pub(super) format: Option<Format>,
    uri: Uri,
    tls: TlsConnector,
    name: ServerName<'static>,
    token: Option<HeaderValue>,
    idle: Pool,
    pub(crate) health: super::health::Health,
}

impl Endpoint {
    pub(crate) fn required_alias(&self) -> Option<&str> {
        self.config.required_alias.as_deref()
    }
    pub(crate) fn supports(&self, responses: bool, payload: &Value) -> bool {
        (!self.config.managed || self.credential().is_ok())
            && self.format.is_none_or(|f| {
                responses
                    && f.request(payload, &self.config.model, self.config.output_ceiling)
                        .is_ok()
            })
    }
    pub(crate) fn storage(&self) -> bool {
        self.config
            .storage_deployment
            .is_some_and(|id| !id.is_nil())
    }
    pub(crate) fn ceilings(&self) -> (u32, u32) {
        (self.config.input_ceiling, self.config.output_ceiling)
    }
    pub(super) fn load(config: Binding) -> Result<Self> {
        let uri: Uri = config.origin.parse().map_err(|_| Error::Invalid)?;
        if uri.scheme_str() != Some("https")
            || uri.path() != "/"
            || uri.query().is_some()
            || uri.authority().is_none_or(|a| a.as_str().contains('@'))
            || config.origin.contains('#')
            || !config.secret_ref.starts_with("vault://")
            || config.max_idle_connections > 16
            || config.input_ceiling == 0
            || config.output_ceiling == 0
            || !(1..=300).contains(&config.timeout_secs)
        {
            return Err(Error::Invalid);
        }
        let name = ServerName::try_from(uri.host().ok_or(Error::Invalid)?.to_owned())
            .map_err(|_| Error::Invalid)?;
        let mut roots = RootCertStore::empty();
        let certs = CertificateDer::pem_file_iter(&config.ca_file).map_err(|_| Error::Invalid)?;
        for cert in certs {
            roots
                .add(cert.map_err(|_| Error::Invalid)?)
                .map_err(|_| Error::Invalid)?;
        }
        if roots.is_empty() {
            return Err(Error::Invalid);
        }
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Invalid)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let format = match config.adapter.as_str() {
            "openai_compatible" => None,
            "anthropic" => Some(Format::Anthropic),
            "gemini" => Some(Format::Gemini),
            _ => return Err(Error::Invalid),
        };
        if format.is_some() && config.storage_deployment.is_some() {
            return Err(Error::Invalid);
        }
        let token = if config.managed {
            None
        } else {
            let credential =
                std::fs::read_to_string(&config.key_file).map_err(|_| Error::Invalid)?;
            Some(super::managed::header(
                &config,
                credential.trim_end_matches(['\r', '\n']),
            )?)
        };
        Ok(Self {
            config,
            format,
            uri,
            tls: TlsConnector::from(Arc::new(tls)),
            name,
            token,
            idle: Pool::default(),
            health: Default::default(),
        })
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(if self.config.managed {
            super::managed::read(&self.config)
                .ok()
                .flatten()
                .map_or(1, |v| v.timeout)
        } else {
            self.config.timeout_secs
        })
    }
    fn credential(&self) -> Result<HeaderValue> {
        if let Some(v) = &self.token {
            return Ok(v.clone());
        }
        let record = super::managed::read(&self.config)?
            .filter(|v| v.enabled)
            .ok_or(Error::Offline)?;
        super::managed::header(&self.config, &record.credential)
    }

    // Only return a connection after validating the receipt and consuming the body.
    pub fn recycle(&self, socket: Socket) {
        self.idle.put(socket, self.config.max_idle_connections);
    }

    pub async fn open(&self) -> Result<Socket> {
        if let Some(socket) = self.idle.take() {
            return Ok(socket);
        }
        let tcp = TcpStream::connect((
            self.uri.host().ok_or(Error::Invalid)?,
            self.uri.port_u16().unwrap_or(443),
        ))
        .await
        .map_err(|_| Error::Offline)?;
        tcp.set_nodelay(true).map_err(|_| Error::Offline)?;
        let tls = self
            .tls
            .connect(self.name.clone(), tcp)
            .await
            .map_err(|_| Error::Offline)?;
        let (send, connection) = http1::handshake(TokioIo::new(tls))
            .await
            .map_err(|_| Error::Offline)?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(send)
    }

    pub async fn send(
        &self,
        socket: &mut Socket,
        path: &str,
        data: Value,
        permit: &super::health::Permit,
    ) -> Result<Incoming> {
        let stream = data["stream"] == true || path.ends_with(":streamGenerateContent?alt=sse");
        let request = if data.is_null() {
            Request::get(path)
        } else {
            Request::post(path)
        };
        let request = if self.config.max_idle_connections == 0 {
            request.header("connection", "close")
        } else {
            request
        };
        let token = self.credential()?;
        let request = match self.format {
            None => request.header("authorization", token),
            Some(Format::Anthropic) => request
                .header("x-api-key", token)
                .header("anthropic-version", "2023-06-01"),
            Some(Format::Gemini) => request.header("x-goog-api-key", token),
        }
        .header("host", self.uri.authority().ok_or(Error::Invalid)?.as_str())
        .header("content-type", "application/json")
        .header(
            "accept",
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .body(if data.is_null() {
            Body::empty()
        } else {
            Body::from(data.to_string())
        })
        .map_err(|_| Error::Invalid)?;
        let response = socket
            .send_request(request)
            .await
            .map_err(|_| Error::BadReply)?;
        permit.observe(response.status().as_u16(), response.headers());
        if response.status() == 429 {
            return Err(Error::Limited);
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.split(';').next())
            .unwrap_or_default()
            .trim();
        if response.status() != 200
            || !mime.eq_ignore_ascii_case(if stream {
                "text/event-stream"
            } else {
                "application/json"
            })
        {
            return Err(Error::BadReply);
        }
        Ok(response.into_body())
    }
}
