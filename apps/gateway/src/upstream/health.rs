//! Each approved project/provider/model binding owns its own breaker.
//! A provider throttle holds only the affected project key.
use axum::http::HeaderMap;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const RETRY: Duration = Duration::from_secs(10);

fn backoff(headers: &HeaderMap) -> Duration {
    let delay = headers
        .get("retry-after")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| {
            s.parse::<u64>().ok().map(Duration::from_secs).or_else(|| {
                httpdate::parse_http_date(s)
                    .ok()?
                    .duration_since(SystemTime::now())
                    .ok()
            })
        })
        .unwrap_or(RETRY);
    delay.clamp(Duration::from_secs(1), Duration::from_secs(300))
}
#[derive(Default)]
struct State {
    throttled: HashMap<Uuid, Instant>,
    unavailable: Option<Instant>,
    probing: bool,
}
impl State {
    fn allows(&self, key: Uuid, now: Instant) -> bool {
        !self.probing
            && self.unavailable.is_none_or(|end| now >= end)
            && self.throttled.get(&key).is_none_or(|end| now >= *end)
    }
}
#[derive(Clone, Default)]
pub(crate) struct Health(Arc<Mutex<State>>);
impl Health {
    pub fn ready(&self, key: Uuid) -> bool {
        self.0.lock().is_ok_and(|s| s.allows(key, Instant::now()))
    }
    pub fn acquire(&self, key: Uuid) -> Option<Permit> {
        self.try_at(key, Instant::now())
    }
    fn try_at(&self, key: Uuid, now: Instant) -> Option<Permit> {
        let mut s = self.0.lock().ok()?;
        if !s.allows(key, now) {
            return None;
        }
        s.throttled.remove(&key);
        let probe = s.unavailable.take().is_some();
        s.probing = probe;
        Some(Permit {
            health: self.clone(),
            key,
            probe,
        })
    }
}

pub(crate) struct Permit {
    health: Health,
    key: Uuid,
    probe: bool,
}
impl Permit {
    pub(super) fn observe(&self, code: u16, headers: &HeaderMap) {
        let now = Instant::now();
        if let Ok(mut s) = self.health.0.lock() {
            match code {
                429 => {
                    s.throttled.retain(|_, until| *until > now);
                    let until = now + backoff(headers);
                    s.throttled
                        .entry(self.key)
                        .and_modify(|end| *end = (*end).max(until))
                        .or_insert(until);
                }
                500..=599 => {
                    let until = now + backoff(headers);
                    s.unavailable = Some(s.unavailable.unwrap_or(now).max(until));
                }
                _ => (),
            }
        }
    }
    pub(super) fn offline(&self) {
        self.observe(503, &HeaderMap::new())
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        if self.probe
            && let Ok(mut state) = self.health.0.lock()
        {
            state.probing = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn throttle_isolated_and_only_one_recovery_probe() {
        let health = Health::default();
        let key = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut h = HeaderMap::new();
        h.insert("retry-after", "3600".parse().unwrap());
        assert_eq!(backoff(&h), Duration::from_secs(300));
        let token = health.acquire(key).unwrap();
        token.observe(429, &h);
        assert!(!health.ready(key) && health.ready(other));
        assert!(Health::default().ready(key));
        assert!(
            health
                .try_at(key, Instant::now() + Duration::from_secs(301))
                .is_some()
        );
        h.insert("retry-after", "bad-date".parse().unwrap());
        token.observe(503, &h);
        assert!(!health.ready(other));
        let later = Instant::now() + Duration::from_secs(11);
        let probe = health.try_at(other, later).unwrap();
        assert!(health.try_at(key, later).is_none());
        drop(probe);
        assert!(health.ready(key));
    }
}
