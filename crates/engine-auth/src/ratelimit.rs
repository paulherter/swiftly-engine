//! Sliding-window rate limits (SECURITY.md 2.4). Keys are strings (client IP /64-grouped by the
//! caller, secret hash, account); the map is capped, so random source IPs can not grow it.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub max: u32,
    pub window_ms: i64,
}

impl Limit {
    pub const fn per_minute(max: u32) -> Self {
        Limit {
            max,
            window_ms: 60_000,
        }
    }
}

pub struct RateLimiter {
    limit: Limit,
    max_keys: usize,
    hits: Mutex<HashMap<String, VecDeque<i64>>>,
}

impl RateLimiter {
    pub fn new(limit: Limit, max_keys: usize) -> Self {
        RateLimiter {
            limit,
            max_keys,
            hits: Mutex::new(HashMap::new()),
        }
    }

    /// Counts one attempt. `Err(retry_after_ms)` when the key is over its limit.
    pub fn check(&self, key: &str, now: i64) -> Result<(), i64> {
        let mut map = match self.hits.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if map.len() >= self.max_keys && !map.contains_key(key) {
            // Drop idle keys first. If the map is still full, evict the oldest key that is NOT
            // over its limit: a throttled key is exactly what must stay (evicting it would
            // reset an attacker's, or a victim's, block). With nothing to evict, the new key
            // is refused (fail closed) until the window passes.
            let (window, max) = (self.limit.window_ms, self.limit.max as usize);
            map.retain(|_, q| q.back().is_some_and(|t| now - t < window));
            if map.len() >= self.max_keys {
                let victim = map
                    .iter()
                    .filter(|(_, q)| q.iter().filter(|t| now - **t < window).count() < max)
                    .min_by_key(|(_, q)| q.back().copied().unwrap_or(0))
                    .map(|(k, _)| k.clone());
                match victim {
                    Some(k) => {
                        map.remove(&k);
                    }
                    None => {
                        let first = map
                            .values()
                            .filter_map(|q| q.front().copied())
                            .min()
                            .unwrap_or(now);
                        return Err((first + window - now).max(1));
                    }
                }
            }
        }
        let q = map.entry(key.to_owned()).or_default();
        while q.front().is_some_and(|t| now - t >= self.limit.window_ms) {
            q.pop_front();
        }
        if q.len() as u32 >= self.limit.max {
            let first = q.front().copied().unwrap_or(now);
            return Err((first + self.limit.window_ms - now).max(1));
        }
        q.push_back(now);
        Ok(())
    }

    /// Whether `key` may try right now, without counting a try: for callers that only count what
    /// turned out wrong. `Err(retry_after_ms)` when it is over its limit. A full table that holds
    /// nothing but throttled keys refuses a new one, like [`RateLimiter::check`].
    pub fn open(&self, key: &str, now: i64) -> Result<(), i64> {
        let map = match self.hits.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let (window, max) = (self.limit.window_ms, self.limit.max as usize);
        let live = |q: &VecDeque<i64>| q.iter().filter(|t| now - **t < window).count();
        match map.get(key) {
            Some(q) if live(q) >= max => {
                let first = q.iter().find(|t| now - **t < window).copied();
                Err((first.unwrap_or(now) + window - now).max(1))
            }
            None if map.len() >= self.max_keys && map.values().all(|q| live(q) >= max) => {
                Err(window.max(1))
            }
            _ => Ok(()),
        }
    }

    /// Takes back the newest hit of `key` (a login that turned out right is not a guess).
    pub fn refund(&self, key: &str) {
        let mut map = match self.hits.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(q) = map.get_mut(key) {
            q.pop_back();
            if q.is_empty() {
                map.remove(key);
            }
        }
    }

    pub fn len(&self) -> usize {
        match self.hits.lock() {
            Ok(g) => g.len(),
            Err(p) => p.into_inner().len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eleventh_in_a_minute_is_refused_then_recovers() {
        let r = RateLimiter::new(Limit::per_minute(10), 100);
        for i in 0..10 {
            assert!(r.check("ip", i).is_ok());
        }
        assert!(r.check("ip", 11).is_err());
        assert!(r.check("other", 11).is_ok());
        assert!(r.check("ip", 61_000).is_ok());
    }

    #[test]
    fn looking_counts_nothing_and_sees_the_limit() {
        let r = RateLimiter::new(Limit::per_minute(10), 2);
        for _ in 0..50 {
            assert!(r.open("ip", 1).is_ok());
        }
        assert!(r.is_empty());
        for i in 0..10 {
            assert!(r.open("ip", i).is_ok());
            r.check("ip", i).unwrap();
        }
        assert_eq!(r.open("ip", 11), Err(59_989));
        assert!(r.open("ip", 61_000).is_ok());
        // A full table of throttled keys lets nobody new in.
        for i in 0..10 {
            r.check("second", i).unwrap();
        }
        assert!(r.open("third", 11).is_err());
    }

    #[test]
    fn a_refunded_hit_does_not_count() {
        let r = RateLimiter::new(Limit::per_minute(2), 100);
        for i in 0..20 {
            assert!(r.check("ip", i).is_ok());
            r.refund("ip");
        }
        assert!(r.check("ip", 30).is_ok());
        assert!(r.check("ip", 31).is_ok());
        assert!(r.check("ip", 32).is_err());
    }

    #[test]
    fn map_stays_capped() {
        let r = RateLimiter::new(Limit::per_minute(10), 50);
        for i in 0..500 {
            assert!(r.check(&format!("ip{i}"), i).is_ok());
        }
        assert!(r.len() <= 50);
    }

    #[test]
    fn a_flood_of_other_keys_does_not_evict_a_throttled_key() {
        let r = RateLimiter::new(Limit::per_minute(3), 50);
        for i in 0..3 {
            assert!(r.check("attacker", i).is_ok());
        }
        assert!(r.check("attacker", 4).is_err());
        // Thousands of other keys pass through a map of 50.
        for i in 0..5_000 {
            let _ = r.check(&format!("flood{i}"), 10 + i);
        }
        assert!(r.len() <= 50);
        // Still blocked inside its window: it was not forgotten.
        assert!(r.check("attacker", 5_000).is_err());
        // ...and it recovers when the window has passed.
        assert!(r.check("attacker", 61_000).is_ok());
    }

    #[test]
    fn when_every_key_is_throttled_a_new_key_is_refused() {
        let r = RateLimiter::new(Limit::per_minute(1), 3);
        for k in ["a", "b", "c"] {
            assert!(r.check(k, 0).is_ok());
            assert!(r.check(k, 1).is_err());
        }
        assert!(r.check("new", 2).is_err(), "fail closed, nobody is evicted");
        assert!(r.check("a", 3).is_err());
        assert!(r.check("new", 61_000).is_ok());
    }
}
