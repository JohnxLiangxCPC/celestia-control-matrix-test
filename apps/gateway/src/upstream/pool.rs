//! Idle HTTP/1.1 senders belong to exactly one immutable provider binding.
//! A checkout transfers ownership. There is no pipelining or retry queue.
use axum::body::Body;
use hyper::client::conn::http1;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::{Instant, sleep_until};

pub(super) type Socket = http1::SendRequest<Body>;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct State {
    idle: VecDeque<(Instant, Socket)>,
    reaping: bool,
}

impl State {
    fn prune(&mut self, now: Instant) {
        self.idle
            .retain(|(until, socket)| now < *until && socket.is_ready());
    }
}

#[derive(Default)]
pub(super) struct Pool(Arc<Mutex<State>>);

impl Pool {
    pub fn take(&self) -> Option<Socket> {
        let mut state = self.0.lock().ok()?;
        state.prune(Instant::now());
        state.idle.pop_back().map(|(_, socket)| socket)
    }

    pub fn put(&self, socket: Socket, limit: u8) {
        if limit == 0 || !socket.is_ready() {
            return;
        }
        let Ok(mut state) = self.0.lock() else { return };
        let now = Instant::now();
        state.prune(now);
        if state.idle.len() >= usize::from(limit) {
            state.idle.pop_front();
        }
        state.idle.push_back((now + IDLE_TIMEOUT, socket));
        if !state.reaping {
            state.reaping = true;
            tokio::spawn(Self::reap(Arc::downgrade(&self.0)));
        }
    }

    // One timer per active pool. Never retain a binding after shutdown.
    async fn reap(weak: Weak<Mutex<State>>) {
        loop {
            let next = {
                let Some(pool) = weak.upgrade() else { return };
                let Ok(mut state) = pool.lock() else { return };
                state.prune(Instant::now());
                let Some((until, _)) = state.idle.front() else {
                    state.reaping = false;
                    return;
                };
                *until
            };
            sleep_until(next).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper_util::rt::TokioIo;
    use tokio::io::{DuplexStream, duplex};

    async fn ready_socket() -> (Socket, DuplexStream) {
        let (client, server) = duplex(1024);
        let (mut socket, conn) = http1::handshake(TokioIo::new(client)).await.unwrap();
        tokio::spawn(conn);
        socket.ready().await.unwrap();
        (socket, server)
    }

    #[tokio::test]
    async fn idle_limit_expiry_and_exclusive_checkout() {
        let pool = Pool::default();
        let (first, _a) = ready_socket().await;
        let (second, _b) = ready_socket().await;
        let (third, _c) = ready_socket().await;
        pool.put(first, 0);
        assert!(pool.take().is_none());
        pool.put(second, 1);
        pool.put(third, 1);
        let socket = pool.take().unwrap();
        assert!(pool.take().is_none());
        pool.put(socket, 1);
        let mut state = pool.0.lock().unwrap();
        let expiry = state.idle.front().unwrap().0;
        state.prune(expiry);
        assert!(state.idle.is_empty());
    }

    #[tokio::test]
    async fn discard_closed_peers_before_checkout() {
        let pool = Pool::default();
        let (socket, peer) = ready_socket().await;
        pool.put(socket, 4);
        assert_eq!(pool.0.lock().unwrap().idle.len(), 1);
        drop(peer);
        tokio::time::timeout(Duration::from_secs(2), async {
            while pool
                .0
                .lock()
                .unwrap()
                .idle
                .front()
                .is_some_and(|(_, socket)| !socket.is_closed())
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(pool.take().is_none());
    }
}
