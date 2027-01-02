//! The public address of the server while it runs, and the mark of a request that came over the own HTTPS.

use std::sync::{Arc, PoisonError, RwLock};

/// A request extension: the server itself ended the TLS of this connection. No header says so.
#[derive(Clone, Copy, Debug)]
pub struct OverTls;

/// `https://tv.example.org`, once it was seen working; shared by everybody who writes links.
#[derive(Clone, Debug, Default)]
pub struct LiveOrigin(Arc<RwLock<Option<String>>>);

impl LiveOrigin {
    pub fn set(&self, origin: Option<String>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = origin;
    }

    pub fn get(&self) -> Option<String> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether a `Host` value (or the one a trusted proxy passed on) is this address.
    pub fn is_host(&self, host: &str) -> bool {
        self.get().is_some_and(|o| {
            o.strip_prefix("https://")
                .is_some_and(|own| same_host(own, host))
        })
    }
}

/// The same `host[:port]`; `:443` may be missing on one side.
pub fn same_host(a: &str, b: &str) -> bool {
    let plain = |h: &str| {
        let h = h.trim().to_ascii_lowercase();
        let h = h.strip_suffix(":443").unwrap_or(&h);
        h.trim_end_matches('.').to_owned()
    };
    plain(a) == plain(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_is_compared_whole() {
        let o = LiveOrigin::default();
        assert!(!o.is_host("tv.example.org"));
        o.set(Some("https://tv.example.org".into()));
        assert!(o.is_host("TV.example.org:443") && o.is_host("tv.example.org."));
        for other in [
            "tv.example.org:8096",
            "example.org",
            "tv.example.org.evil.test",
            "",
        ] {
            assert!(!o.is_host(other), "{other}");
        }
    }
}
