//! Fixed-cardinality, bounded samples. No request paths, payloads or identities.
use crate::{single::Models, synthetic::Mock};
use axum::{
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use gateway_control::store::Tenant;
use sqlx::PgPool;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};
use tokio_stream::StreamExt;

#[derive(Default)]
struct Samples(Mutex<VecDeque<u64>>);
impl Samples {
    fn record(&self, at: Instant) {
        if let Ok(mut times) = self.0.lock() {
            if times.len() >= 4096 {
                times.pop_front();
            }
            times.push_back(at.elapsed().as_micros() as u64);
        }
    }
    fn render(&self, label: &str) -> String {
        let mut times: Vec<_> = self
            .0
            .lock()
            .map(|v| v.iter().copied().collect())
            .unwrap_or_default();
        times.sort_unstable();
        [95, 99]
            .into_iter()
            .map(|p| {
                format!(
                    "celestia_{label}_p{p}_microseconds {}\n",
                    times
                        .get((times.len() * p).div_ceil(100).saturating_sub(1))
                        .copied()
                        .unwrap_or_default()
                )
            })
            .collect()
    }
}
#[derive(Default)]
pub(crate) struct Metrics {
    requests: AtomicU64,
    active: AtomicU64,
    canceled: AtomicU64,
    denied: [AtomicU64; 4],
    latency: Samples,
    ttft: Samples,
}
struct Flight {
    metrics: Arc<Metrics>,
    start: Instant,
    streaming: bool,
    first: bool,
}
impl Drop for Flight {
    fn drop(&mut self) {
        self.metrics.active.fetch_sub(1, Relaxed);
        self.metrics.latency.record(self.start);
        if self.streaming {
            self.metrics.canceled.fetch_add(1, Relaxed);
        }
    }
}
pub(crate) async fn observe(
    State(metrics): State<Arc<Metrics>>,
    request: Request,
    next: Next,
) -> Response {
    metrics.requests.fetch_add(1, Relaxed);
    metrics.active.fetch_add(1, Relaxed);
    let mut flight = Flight {
        metrics,
        start: Instant::now(),
        streaming: false,
        first: true,
    };
    let response = next.run(request).await;
    let (parts, body) = response.into_parts();
    if let Some(index) = [401, 403, 404, 429]
        .iter()
        .position(|s| *s == parts.status.as_u16())
    {
        flight.metrics.denied[index].fetch_add(1, Relaxed);
    }
    flight.streaming = parts
        .headers
        .get("content-type")
        .is_some_and(|v| v == "text/event-stream");
    let stream = body.into_data_stream().map(move |data| {
        if let Ok(bytes) = &data
            && flight.streaming
        {
            if flight.first {
                flight.metrics.ttft.record(flight.start);
                flight.first = false;
            }
            if bytes.starts_with(b"data: [DONE]") {
                flight.streaming = false;
            }
        }
        data
    });
    Response::from_parts(parts, Body::from_stream(stream))
}
impl Metrics {
    pub(crate) async fn scrape(
        &self,
        pool: &PgPool,
        tenant: Tenant,
        models: &Models,
        mock: &Mock,
    ) -> Result<String, StatusCode> {
        let mut tx = tenant
            .begin(pool)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let version = models
            .installed
            .read(jsonwebtoken::get_current_timestamp())
            .map(|e| e.revision.revision)
            .unwrap_or_default();
        let values:Vec<i64>=sqlx::query_scalar("SELECT ARRAY[
 (SELECT count(*) FROM celestia.outbox WHERE sent_at IS NULL),
 (SELECT count(*) FROM celestia.operations WHERE outcome='unknown'),
 (SELECT count(*) FROM celestia.tasks WHERE state NOT IN ('completed','failed','canceled') AND deadline<now()),
 (SELECT coalesce(max(extract(epoch FROM now()-created_at)),0)::bigint FROM celestia.reservations WHERE state IN ('pending','held','dispatched')),
 (SELECT count(*) FROM celestia.reservations WHERE state='pending'),
 (SELECT coalesce(max(revision),0)-$1 FROM celestia.revisions),
 (SELECT count(*) FROM celestia.reservations r WHERE (state='posted') IS DISTINCT FROM EXISTS (SELECT FROM celestia.ledger_entries l WHERE l.reservation_id=r.reservation_id AND l.reason IS NULL))
 ]").bind(version as i64).fetch_one(&mut *tx).await.map_err(|_|StatusCode::SERVICE_UNAVAILABLE)?;
        tx.commit()
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let mut text = format!(
            "celestia_model_calls_total {}\ncelestia_tool_writes_total {}\ncelestia_tool_reads_total {}\ncelestia_agent_dispatches_total {}\ncelestia_requests_total {}\ncelestia_active_requests {}\ncelestia_stream_cancellations_total {}\n",
            models.calls.load(Relaxed),
            mock.writes.load(Relaxed),
            mock.reads.load(Relaxed),
            mock.dispatches.load(Relaxed),
            self.requests.load(Relaxed),
            self.active.load(Relaxed),
            self.canceled.load(Relaxed)
        );
        for (name, value) in [
            "outbox_backlog",
            "unknown_operations",
            "stalled_tasks",
            "oldest_reservation_seconds",
            "pending_reconciliation",
            "snapshot_lag",
            "posting_discrepancies",
        ]
        .iter()
        .zip(values)
        {
            text.push_str(&format!("celestia_{name} {value}\n"));
        }
        for (status, n) in [401, 403, 404, 429].iter().zip(&self.denied) {
            text.push_str(&format!(
                "celestia_denied_{status}_total {}\n",
                n.load(Relaxed)
            ))
        }
        Ok(text + &self.latency.render("request") + &self.ttft.render("ttft"))
    }
}
