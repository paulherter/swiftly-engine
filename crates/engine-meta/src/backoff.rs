//! Retry schedule and the negative cache. State lives in `setting` under `meta:state:<item id>`.

use std::time::Duration;

const HOUR: u64 = 3600;

/// Wait after the n-th failure in a row: 1 h, 6 h, 24 h, then 7 d.
pub fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 | 1 => HOUR,
        2 => 6 * HOUR,
        3 => 24 * HOUR,
        _ => 7 * 24 * HOUR,
    })
}

/// "Nothing found" is remembered this long (ARCHITECTURE.md 2.4: 14 days).
pub const NEGATIVE_CACHE: Duration = Duration::from_secs(14 * 24 * HOUR);

/// Must something wait until `until`? No wait here is longer than [`NEGATIVE_CACHE`].
pub(crate) fn rests(until: i64, now_ms: i64) -> bool {
    let longest = i64::try_from(NEGATIVE_CACHE.as_millis()).unwrap_or(i64::MAX);
    engine_domain::still_waits(until, now_ms, longest)
}

/// Version of the matching rules. A "no match" remembered under older rules does not block: a
/// new rule (head part of the name, English search, aliases) gets its chance on every item.
pub const MATCH_RULES: u32 = 3;

/// Per item: why and until when we do not ask the provider again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct MetaState {
    /// Failures in a row (network, 5xx, 429).
    pub failures: u32,
    /// No provider call before this Unix ms.
    pub not_before_ms: i64,
    /// The last answer was "no match".
    pub negative: bool,
    /// The [`MATCH_RULES`] a "no match" was found under.
    #[serde(default)]
    pub rules: u32,
}

impl MetaState {
    pub fn blocked(&self, now_ms: i64) -> bool {
        rests(self.not_before_ms, now_ms) && !(self.negative && self.rules != MATCH_RULES)
    }

    pub fn after_failure(self, now_ms: i64, retry_after: Option<Duration>) -> MetaState {
        let failures = self.failures.saturating_add(1);
        let wait = retry_after
            .unwrap_or_default()
            .max(retry_delay(failures))
            .as_millis();
        MetaState {
            failures,
            not_before_ms: now_ms.saturating_add(i64::try_from(wait).unwrap_or(i64::MAX / 2)),
            negative: false,
            rules: 0,
        }
    }

    pub fn after_no_match(now_ms: i64) -> MetaState {
        MetaState {
            failures: 0,
            not_before_ms: now_ms
                .saturating_add(i64::try_from(NEGATIVE_CACHE.as_millis()).unwrap_or(0)),
            negative: true,
            rules: MATCH_RULES,
        }
    }
}

pub fn state_key(item: &engine_domain::Id) -> String {
    engine_domain::meta_state_key(item)
}
