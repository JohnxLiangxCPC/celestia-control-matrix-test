use gateway_llm::sse::{Decoder, Error, Event};
use serde_json::json;

fn decode<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Result<Vec<Event>, Error> {
    let mut decoder = Decoder::default();
    let mut events = vec![];
    for chunk in chunks {
        decoder.feed(chunk, |e| events.push(e))?;
    }
    decoder.finish()?;
    Ok(events)
}

#[test]
fn all_boundaries_preserve_content_tool_fragments_and_usage() {
    let first = json!({"choices":[{"index":0,"delta":{"content":"星🌙","tool_calls":[{"index":0,"function":{"arguments":"{\"id\":"}}]}}]});
    let second = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"7}"}}]}}]});
    let stream = format!(
        ":heartbeat\r\ndata: {first}\r\n\r\ndata:{second}\n\ndata: {{\"choices\":[],\r\ndata: \"usage\":{{\"total_tokens\":5}}}}\r\n\r\ndata: [DONE]\r\n\r\n"
    );
    let bytes = stream.as_bytes();
    let expected = vec![
        Event::Chunk(first),
        Event::Chunk(second),
        Event::Chunk(json!({"choices":[],"usage":{"total_tokens":5}})),
        Event::Done,
    ];
    assert_eq!(decode([bytes]).unwrap(), expected);
    for split in 0..=bytes.len() {
        assert_eq!(
            decode([&bytes[..split], &bytes[split..]]).unwrap(),
            expected,
            "split {split}"
        );
    }
    assert_eq!(decode(bytes.chunks(1)).unwrap(), expected);
}

#[test]
fn incomplete_invalid_and_excessive_frames_fail_closed() {
    assert_eq!(
        decode([b"data: \xe2\x98".as_slice()]),
        Err(Error::InvalidUtf8)
    );
    assert_eq!(
        decode([b"data: {}\n\n".as_slice()]),
        Err(Error::Interrupted)
    );
    assert_eq!(decode([b"data: {\n\n".as_slice()]), Err(Error::InvalidJson));
    assert_eq!(
        decode([b"data: [DONE]\r\rdata: {}\r\r".as_slice()]),
        Err(Error::AfterDone)
    );
    assert_eq!(
        decode([vec![b'x'; Decoder::LIMIT + 1].as_slice()]),
        Err(Error::TooLarge)
    );
}

use gateway_llm::inference::{End, relay};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    sync::mpsc,
    time::{Duration, timeout},
};

#[tokio::test]
async fn interruption_does_not_redispatch() {
    for sent in [0, 1] {
        let (tx, rx) = mpsc::channel(1);
        let (output, mut client) = mpsc::channel(1);
        if sent == 1 {
            tx.send(b"data: {}\n\n".to_vec()).await.unwrap();
        }
        drop(tx);
        let mut calls = 0;
        let record = relay(
            "a".into(),
            || {
                calls += 1;
                rx
            },
            output,
        )
        .await;
        assert_eq!(record.end, End::Interrupted);
        assert_eq!(record.sent, sent);
        assert!(record.pending_reconciliation());
        assert_eq!(calls, 1);
        assert_eq!(client.recv().await.is_some(), sent == 1);
    }
}

#[tokio::test]
async fn e03_slow_then_disconnected_reader() {
    timeout(Duration::from_secs(3), async {
        let (upstream, rx) = mpsc::channel(1);
        let (output, mut client) = mpsc::channel(1);
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let worker = tokio::spawn(relay(
            "attempt-3".into(),
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                rx
            },
            output,
        ));
        let chunk = b"data: {\"choices\":[]}\r\n\r\n".to_vec();
        upstream.send(chunk.clone()).await.unwrap();
        assert!(matches!(client.recv().await, Some(Event::Chunk(_))));
        // One queued output, one in flight, one queued upstream. No more reads.
        for _ in 0..3 {
            upstream.send(chunk.clone()).await.unwrap();
        }
        assert!(matches!(
            upstream.try_send(chunk),
            Err(mpsc::error::TrySendError::Full(_))
        ));
        drop(client);
        upstream.closed().await;
        let report = worker.await.unwrap();
        assert_eq!(report.attempt_id, "attempt-3");
        assert_eq!(report.end, End::ClientGone);
        assert!(report.pending_reconciliation());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    })
    .await
    .expect("cancellation deadline");
}

#[tokio::test]
async fn client_cancel_while_upstream_is_idle() {
    let (tx, rx) = mpsc::channel(1);
    let (output, client) = mpsc::channel(1);
    drop(client);
    let report = timeout(Duration::from_secs(2), relay("idle".into(), || rx, output))
        .await
        .unwrap();
    assert!(tx.is_closed());
    assert_eq!(report.end, End::ClientGone);
}

#[tokio::test]
async fn terminal_usage_is_preserved() {
    let (tx, rx) = mpsc::channel(1);
    let (output, _client) = mpsc::channel(2);
    tx.send(b"data: {\"usage\":{\"total_tokens\":3}}\n\ndata: [DONE]\n\n".to_vec())
        .await
        .unwrap();
    let record = relay("a".into(), || rx, output).await;
    assert_eq!(record.end, End::Complete);
    assert!(!record.pending_reconciliation());
    assert_eq!(record.usage.unwrap()["total_tokens"], 3);
}
