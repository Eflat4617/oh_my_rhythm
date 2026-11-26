//! Request limits of account mode (PHASE8-PLAN §2.4) that live in memory:
//! by client address and by device. They start empty when the server
//! starts; the login locks, which must outlast a restart, are in the
//! accounts file (`db.rs`).
//!
//! The server listens on loopback only, behind Caddy, which puts the
//! client's address in `X-Forwarded-For`. That header is believed only from
//! a loopback peer, and only its last entry (the one the nearest proxy
//! added).

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;

use axum::http::HeaderMap;

/// Above this many keys a limiter drops those with no event in its period.
const PRUNE_ABOVE: usize = 4096;

/// At most `limit` events per key in any `period_ms`.
#[derive(Debug)]
pub struct Limiter<K> {
    limit: usize,
    period_ms: i64,
    events: Mutex<HashMap<K, VecDeque<i64>>>,
}

impl<K: Eq + Hash + Clone> Limiter<K> {
    #[must_use]
    pub fn new(limit: usize, period_ms: i64) -> Self {
        Self {
            limit,
            period_ms,
            events: Mutex::new(HashMap::new()),
        }
    }

    /// Counts an event for `key` now, or refuses it: `Err(ms)` is how long
    /// until one more is allowed. A refused event is not counted.
    ///
    /// # Errors
    ///
    /// The wait, when `key` had `limit` events in the period.
    pub fn admit(&self, key: &K, now_ms: i64) -> Result<(), i64> {
        let mut events = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let since = now_ms.saturating_sub(self.period_ms);
        if events.len() > PRUNE_ABOVE {
            events.retain(|_, times| times.back().is_some_and(|last| *last > since));
        }
        let times = events.entry(key.clone()).or_default();
        while times.front().is_some_and(|first| *first <= since) {
            times.pop_front();
        }
        if times.len() >= self.limit {
            let first = times.front().copied().unwrap_or(now_ms);
            return Err((first + self.period_ms - now_ms).max(1));
        }
        times.push_back(now_ms);
        Ok(())
    }
}

/// The client's address: the last entry of `X-Forwarded-For` when the
/// peer is a loopback address (the proxy in front), else the peer's. A
/// request with no peer (a test calling the handler) counts as loopback.
#[must_use]
pub fn client_ip(peer: Option<SocketAddr>, headers: &HeaderMap) -> IpAddr {
    let peer = peer.map(|peer| peer.ip());
    if peer.is_none_or(|ip| ip.is_loopback())
        && let Some(forwarded) = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit(',').next())
            .and_then(|entry| entry.trim().parse::<IpAddr>().ok())
    {
        return forwarded;
    }
    peer.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn a_limiter_allows_so_many_in_a_period() {
        let limiter = Limiter::new(3, 1000);
        assert_eq!(limiter.admit(&"a", 0), Ok(()));
        assert_eq!(limiter.admit(&"a", 100), Ok(()));
        assert_eq!(limiter.admit(&"a", 200), Ok(()));
        assert_eq!(limiter.admit(&"a", 300), Err(700));
        assert_eq!(limiter.admit(&"b", 300), Ok(()));
        // A refusal is not counted: the first event leaves the period.
        assert_eq!(limiter.admit(&"a", 1000), Ok(()));
        assert_eq!(limiter.admit(&"a", 1001), Err(99));
        assert_eq!(limiter.admit(&"a", 1100), Ok(()));
    }

    #[test]
    fn the_forwarded_address_counts_from_a_loopback_peer_only() {
        let loopback: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let outside: SocketAddr = "192.0.2.7:50000".parse().unwrap();
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(Some(loopback), &headers), loopback.ip());
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 198.51.100.4"),
        );
        let last: IpAddr = "198.51.100.4".parse().unwrap();
        assert_eq!(client_ip(Some(loopback), &headers), last);
        assert_eq!(client_ip(None, &headers), last);
        assert_eq!(client_ip(Some(outside), &headers), outside.ip());
        headers.append("x-forwarded-for", HeaderValue::from_static("2001:db8::1"));
        assert_eq!(
            client_ip(Some(loopback), &headers),
            "2001:db8::1".parse::<IpAddr>().unwrap()
        );
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("not an address"),
        );
        assert_eq!(client_ip(Some(loopback), &headers), loopback.ip());
    }
}
