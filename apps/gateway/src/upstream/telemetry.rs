//! Optional OTLP/HTTP JSON traces for a trusted local collector. No request data enters this queue.
use axum::{body::Body, http::Request};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpStream, sync::mpsc, time::timeout};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Exporter(Option<mpsc::Sender<Trace>>);
pub(crate) struct Trace {
    tx: Option<mpsc::Sender<Self>>,
    start: Instant,
    epoch: u128,
    id: Uuid,
    times: Vec<(&'static str, u128, u128)>,
    complete: bool,
}
impl Exporter {
    pub fn new(addr: Option<SocketAddr>) -> Result<Self, &'static str> {
        let Some(addr) = addr else {
            return Ok(Self::default());
        };
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err("collector must be local");
        }
        let (tx, mut rx) = mpsc::channel::<Trace>(128);
        tokio::spawn(async move {
            while let Some(trace) = rx.recv().await {
                let _ = timeout(Duration::from_millis(800), send(addr, trace.encode())).await;
            }
        });
        Ok(Self(Some(tx)))
    }

    pub fn start(&self) -> Option<Trace> {
        Some(Trace {
            tx: Some(self.0.clone()?),
            start: Instant::now(),
            epoch: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos(),
            id: Uuid::new_v4(),
            times: Vec::with_capacity(6),
            complete: false,
        })
    }
}
impl Trace {
    pub fn identify(&mut self, id: &str) {
        if let Ok(id) = Uuid::parse_str(id)
            && !id.is_nil()
        {
            self.id = id
        }
    }
    pub fn mark(&mut self, name: &'static str) {
        let since = self.times.last().map(|s| s.2).unwrap_or_default();
        self.times
            .push((name, since, self.start.elapsed().as_nanos()));
    }
    pub fn first_output(&mut self) {
        if self
            .times
            .last()
            .is_some_and(|s| s.0 == "model.reservation")
        {
            self.mark("model.first_output")
        }
    }
    pub fn deferred(&mut self) {
        self.mark("model.background");
        self.complete = true;
    }
    pub fn finish(&mut self) {
        self.mark("model.settlement");
        self.complete = true;
    }
    fn encode(&self) -> Value {
        let id = self.id.simple().to_string();
        let span_id = || Uuid::new_v4().simple().to_string()[..16].to_owned();
        let root = span_id();
        let mut spans = Vec::with_capacity(self.times.len() + 1);
        let last = self.times.last().map(|x| x.2).unwrap_or_default();
        spans.push(json!({"traceId":id,"spanId":root,"kind":2,"name":"model.request","startTimeUnixNano":self.epoch.to_string(),
            "endTimeUnixNano":(self.epoch+last).to_string(),"status":{"code":if self.complete{1}else{2}}}));
        for (phase, begin, end) in &self.times {
            spans.push(json!({"traceId":id,"spanId":span_id(),"parentSpanId":root,"kind":1,"name":phase,
            "startTimeUnixNano":(self.epoch+begin).to_string(),"endTimeUnixNano":(self.epoch+end).to_string()}));
        }
        json!({"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"celestia-gateway"}}]},
          "scopeSpans":[{"scope":{"name":"celestia.upstream"},"spans":spans}]}]})
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            if !self.complete {
                self.mark("model.interrupted")
            }
            let record = Trace {
                tx: None,
                start: self.start,
                epoch: self.epoch,
                id: self.id,
                times: std::mem::take(&mut self.times),
                complete: self.complete,
            };
            let _ = tx.try_send(record);
        }
    }
}

async fn send(addr: SocketAddr, envelope: Value) -> Option<()> {
    let stream = TcpStream::connect(addr).await.ok()?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    let req = Request::post("/v1/traces")
        .header("host", addr.to_string())
        .header("content-type", "application/json")
        .header("connection", "close")
        .body(Body::from(envelope.to_string()))
        .ok()?;
    // The deadline drops the connection as well as the send future.
    tokio::select! {
        biased;
        response=sender.send_request(req)=>response.ok()?.status().is_success().then_some(()),
        _=connection=>None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_only_and_disabled_by_default() {
        assert!(Exporter::new(None).unwrap().start().is_none());
        assert!(Exporter::new(Some("192.0.2.1:4318".parse().unwrap())).is_err());
    }
    #[tokio::test]
    async fn exporter_is_bounded_if_receiver_stops() {
        let (tx, mut rx) = mpsc::channel(1);
        let exporter = Exporter(Some(tx));
        for _ in 0..100 {
            drop(exporter.start())
        }
        let one = rx.try_recv().unwrap();
        assert!(!one.complete);
        assert!(rx.try_recv().is_err());
        drop(rx);
        drop(exporter.start());
    }
}
