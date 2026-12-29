//! Which play session may move a person's position in a title.
//!
//! A phone that was put away in the middle of a film sends its stop long after the film went on
//! on the TV; taken as it comes, that stop throws the TV's position back. So for every person and
//! title the newest session leads: only its reports change position and tick. An older session
//! still shows in the session list. It leads again once it really plays on (its position moves
//! at play speed); a stop alone never does that.
//!
//! In memory only: after a restart the first session that reports leads.

use std::collections::HashMap;

use engine_domain::Id;

use crate::play::ProgressKind;

/// How long an untouched pair of person and title is remembered.
const KEEP_MS: i64 = 24 * 3600 * 1000;
/// The most pairs remembered.
const MAX_PAIRS: usize = 10_000;
/// The older sessions remembered per pair.
const MAX_OLDER: usize = 8;
/// A step forward may be this much longer than the clock allows at double speed.
const SLACK_MS: i64 = 2_000;

/// What the order needs to know of a report.
pub(crate) struct Report<'a> {
    pub kind: ProgressKind,
    /// The play session; without one the device stands for it.
    pub session: Option<&'a str>,
    pub device: Id,
    /// When the session was opened, if the server opened it itself.
    pub opened_at: Option<i64>,
    pub position_ms: i64,
    pub paused: bool,
    pub now: i64,
}

struct Seen {
    session: Option<String>,
    device: Id,
    opened_at: i64,
    position_ms: i64,
    at: i64,
}

impl Seen {
    fn new(r: &Report<'_>) -> Seen {
        Seen {
            session: r.session.map(str::to_owned),
            device: r.device,
            opened_at: r.opened_at.unwrap_or(r.now),
            position_ms: r.position_ms,
            at: r.now,
        }
    }

    fn is(&self, r: &Report<'_>) -> bool {
        match (self.session.as_deref(), r.session) {
            (Some(a), Some(b)) => a == b,
            _ => self.device == r.device,
        }
    }

    fn update(&mut self, r: &Report<'_>) {
        (self.position_ms, self.at) = (r.position_ms, r.now);
    }

    /// The report goes on from the last one at play speed (a quarter to double).
    fn plays_on(&self, r: &Report<'_>) -> bool {
        let (step, wall) = (r.position_ms - self.position_ms, r.now - self.at);
        r.kind == ProgressKind::Progress
            && !r.paused
            && step > 0
            && step <= wall * 2 + SLACK_MS
            && step * 4 >= wall
    }
}

struct Pair {
    leader: Seen,
    older: Vec<Seen>,
}

#[derive(Default)]
pub(crate) struct PlayOrder {
    pairs: HashMap<(Id, String), Pair>,
}

impl PlayOrder {
    /// Notes the report; true when it may change the person's position and tick.
    pub fn counts(&mut self, user: Id, content_key: &str, r: &Report<'_>) -> bool {
        let key = (user, content_key.to_owned());
        let last = |p: &Pair| p.older.iter().map(|s| s.at).fold(p.leader.at, i64::max);
        if self.pairs.len() >= MAX_PAIRS && !self.pairs.contains_key(&key) {
            self.pairs.retain(|_, p| r.now - last(p) <= KEEP_MS);
            if self.pairs.len() >= MAX_PAIRS {
                self.pairs.clear();
            }
        }
        let Some(pair) = self
            .pairs
            .get_mut(&key)
            .filter(|p| r.now - last(p) <= KEEP_MS)
        else {
            let leader = Seen::new(r);
            let older = Vec::new();
            self.pairs.insert(key, Pair { leader, older });
            return true;
        };
        if pair.leader.is(r) {
            pair.leader.update(r);
            return true;
        }
        let known = pair.older.iter().position(|s| s.is(r));
        let leads = r.kind == ProgressKind::Start
            || match known {
                Some(i) => pair.older[i].plays_on(r),
                // Never heard of: newer when the server opened it later, or when it is the same
                // device going on under a new id (one device reports in order).
                None => {
                    r.device == pair.leader.device
                        || r.opened_at.is_some_and(|t| t > pair.leader.opened_at)
                }
            };
        let mut this = match known {
            Some(i) => pair.older.remove(i),
            None => Seen::new(r),
        };
        this.update(r);
        if leads {
            std::mem::swap(&mut pair.leader, &mut this);
        }
        if pair.older.len() >= MAX_OLDER {
            pair.older.remove(0);
        }
        pair.older.push(this);
        leads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(now: i64, session: &str, device: u8, kind: ProgressKind, position_ms: i64) -> Report<'_> {
        Report {
            kind,
            session: Some(session),
            device: Id::from_bytes([device; 16]),
            opened_at: None,
            position_ms,
            paused: false,
            now,
        }
    }

    #[test]
    fn memory_is_bounded_and_forgets_after_a_day() {
        let mut o = PlayOrder::default();
        let user = Id::from_bytes([1; 16]);
        for i in 0..MAX_PAIRS + 5 {
            assert!(o.counts(
                user,
                &format!("k{i}"),
                &at(0, "a", 1, ProgressKind::Start, 0)
            ));
        }
        assert!(o.pairs.len() <= MAX_PAIRS);
        assert!(o.counts(user, "x", &at(0, "tv", 1, ProgressKind::Start, 0)));
        assert!(!o.counts(user, "x", &at(1000, "phone", 2, ProgressKind::Stop, 5)));
        let next_day = KEEP_MS + 1001;
        assert!(o.counts(user, "x", &at(next_day, "phone", 2, ProgressKind::Stop, 5)));
    }

    #[test]
    fn one_device_going_on_under_a_new_id_counts_but_its_old_id_does_not_come_back() {
        let mut o = PlayOrder::default();
        let user = Id::from_bytes([1; 16]);
        assert!(o.counts(user, "x", &at(0, "a", 1, ProgressKind::Start, 0)));
        assert!(o.counts(user, "x", &at(1000, "b", 1, ProgressKind::Progress, 900)));
        assert!(!o.counts(user, "x", &at(1100, "a", 1, ProgressKind::Stop, 100)));
        assert!(o.counts(user, "x", &at(2000, "b", 1, ProgressKind::Stop, 1900)));
    }
}
