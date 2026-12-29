//! One dispatched attempt. Dropping the input receiver cancels the upstream producer.
use crate::sse::{Decoder, Event};
use serde_json::Value;
use tokio::sync::mpsc::{Receiver, Sender};

pub const MAX_READ: usize = 16 * 1024;

#[derive(Debug, PartialEq)]
pub enum End {
    ClientGone,
    Interrupted,
    Complete,
}

/// A terminal record for the accounting sink. T04 does not charge any amount.
#[derive(Debug)]
pub struct Report {
    pub attempt_id: String,
    pub end: End,
    pub sent: usize,
    pub usage: Option<Value>,
}

impl Report {
    pub fn pending_reconciliation(&self) -> bool {
        self.end != End::Complete || self.usage.is_none()
    }
}

pub async fn relay(
    attempt_id: String,
    dispatch: impl FnOnce() -> Receiver<Vec<u8>>,
    downstream: Sender<Event>,
) -> Report {
    let mut upstream = dispatch();
    let mut decoder = Decoder::default();
    let mut report = Report {
        attempt_id,
        end: End::Interrupted,
        sent: 0,
        usage: None,
    };
    loop {
        let bytes = tokio::select! {
            biased;
            _=downstream.closed()=>{report.end=End::ClientGone;return report}
            chunk=upstream.recv()=>match chunk {Some(b) if b.len()<=MAX_READ=>b,_=>return report}
        };
        // Decode only through the next delimiter before awaiting downstream capacity.
        for line in bytes.split_inclusive(|b| matches!(b, b'\r' | b'\n')) {
            let mut next = None;
            if decoder.feed(line, |event| next = Some(event)).is_err() {
                return report;
            }
            let Some(event) = next else { continue };
            if let Event::Chunk(value) = &event
                && let Some(usage) = value.get("usage").filter(|u| u.is_object())
            {
                report.usage = Some(usage.clone());
            }
            let finished = event == Event::Done;
            if downstream.send(event).await.is_err() {
                report.end = End::ClientGone;
                return report;
            }
            report.sent += 1;
            if finished {
                report.end = End::Complete;
                return report;
            }
        }
    }
}
