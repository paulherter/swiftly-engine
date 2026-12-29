//! Stored waiting times and a clock that ran ahead.

/// Must something wait until `until` (Unix ms)? `longest` is the longest wait this place ever gives:
/// a time further away was written while the clock ran ahead, and that wait is over.
#[must_use]
pub fn still_waits(until: i64, now: i64, longest: i64) -> bool {
    until > now && until.saturating_sub(now) <= longest
}
