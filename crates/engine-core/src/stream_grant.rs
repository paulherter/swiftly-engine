//! Bound grants for token-less media requests (SECURITY.md, "Players that cannot send a token").
//!
//! Some players (Findroid/ExoPlayer, Finamp) open the media URL without any token. A grant lets one
//! such request through only when the same client address just made a signed-in request for THAT
//! item (PlaybackInfo, item detail, signed-in audio stream). The request then runs as that user.
//! Memory only, bounded, never persisted.

use std::collections::HashMap;

use engine_domain::Id;

use crate::Core;

/// How long a grant lasts.
pub const GRANT_TTL_MS: i64 = 6 * 60 * 60 * 1000;
/// At most this many grants are kept; the one closest to expiry goes first.
pub const GRANT_CAP: usize = 10_000;

pub(crate) struct Grant {
    token: String,
    source: Option<Id>,
    expires: i64,
}

pub(crate) type GrantMap = HashMap<(String, Id), Grant>;

impl Core {
    /// Remember that the client at `peer` signed in with `token` and asked for `item`
    /// (`source` when it named one file).
    pub fn stream_grant_add(&self, peer: &str, token: &str, item: Id, source: Option<Id>) {
        if peer.is_empty() || token.is_empty() {
            return;
        }
        let now = self.now();
        let Ok(mut m) = self.inner.stream_grants.lock() else {
            return;
        };
        let key = (peer.to_owned(), item);
        if m.len() >= GRANT_CAP && !m.contains_key(&key) {
            m.retain(|_, g| g.expires > now);
            if m.len() >= GRANT_CAP
                && let Some(oldest) = m
                    .iter()
                    .min_by_key(|(_, g)| g.expires)
                    .map(|(k, _)| k.clone())
            {
                m.remove(&oldest);
            }
        }
        m.insert(
            key,
            Grant {
                token: token.to_owned(),
                source,
                expires: now.saturating_add(GRANT_TTL_MS),
            },
        );
    }

    /// The token of the grant for this peer and item, if one is alive and fits the named file.
    pub fn stream_grant_token(&self, peer: &str, item: Id, source: Option<Id>) -> Option<String> {
        let now = self.now();
        let mut m = self.inner.stream_grants.lock().ok()?;
        let key = (peer.to_owned(), item);
        let g = m.get(&key)?;
        if g.expires <= now {
            m.remove(&key);
            return None;
        }
        if let (Some(want), Some(have)) = (source, g.source)
            && want != have
        {
            return None;
        }
        Some(g.token.clone())
    }

    /// Number of grants held (tests).
    pub fn stream_grant_count(&self) -> usize {
        self.inner.stream_grants.lock().map_or(0, |m| m.len())
    }
}
