//! Turns the player's reports into "now playing" and scrobbles. Pure: no clock, no network.
//! The Last.fm rule: a track under 30 s never counts; otherwise it counts once the person has
//! listened for half of it or 4 minutes, whichever is less. Listening time is what advanced:
//! wall time between two reports, capped by how far the position moved, so pausing and seeking
//! forward do not count.

use std::collections::HashMap;

use engine_domain::{Id, PlayNote, PlayPhase};

use crate::listen::{Listen, TrackMeta};

pub const MIN_TRACK_MS: i64 = 30_000;
pub const MAX_NEEDED_MS: i64 = 240_000;
/// A play without any report for this long is forgotten.
const STALE_MS: i64 = 6 * 3_600_000;

/// How far the clock of an app may be behind ours within one play.
const SAME_PLAY_MS: i64 = 60_000;

fn went_back(p: &Playing, pos: i64) -> bool {
    p.meta
        .duration_ms
        .is_some_and(|d| d > 0 && p.last_pos * 10 >= d * 8 && pos * 2 < d)
}

/// Listening time that makes a play count; `None` when the track is too short.
pub fn needed_ms(duration_ms: Option<i64>) -> Option<i64> {
    match duration_ms.filter(|d| *d > 0) {
        Some(d) if d < MIN_TRACK_MS => None,
        Some(d) => Some((d / 2).min(MAX_NEEDED_MS)),
        // A length nobody knows: only the 4 minute part of the rule is left.
        None => Some(MAX_NEEDED_MS),
    }
}

struct Playing {
    item: Id,
    meta: TrackMeta,
    started_ms: i64,
    listened_ms: i64,
    last_pos: i64,
    last_at: i64,
    scrobbled: bool,
    /// A progress report came in (the client keeps us posted).
    progressed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    NowPlaying(Id, TrackMeta),
    Scrobble(Id, Listen),
}

#[derive(Default)]
pub(crate) struct Tracker {
    plays: HashMap<(Id, Id), Playing>,
}

impl Tracker {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.plays.len()
    }

    pub fn feed(&mut self, n: &PlayNote, mut meta: TrackMeta) -> Vec<Action> {
        let mut out = Vec::new();
        self.plays.retain(|_, p| n.at_ms - p.last_at < STALE_MS);
        meta.duration_ms = n.duration_ms.or(meta.duration_ms);
        let key = (n.user, n.device);
        if let Some(at) = n.heard_at {
            return self.heard(n, meta, at);
        }
        let fresh = |meta: TrackMeta| Playing {
            item: n.item,
            meta,
            started_ms: (n.at_ms - n.position_ms.max(0)).min(n.at_ms),
            listened_ms: 0,
            last_pos: n.position_ms.max(0),
            last_at: n.at_ms,
            scrobbled: false,
            progressed: false,
        };
        if n.phase == PlayPhase::Start {
            // A new start replaces whatever this device played before.
            let mut p = fresh(meta);
            p.started_ms = n.at_ms;
            out.push(Action::NowPlaying(n.user, p.meta.clone()));
            self.plays.insert(key, p);
            return out;
        }
        let mut p = match self.plays.remove(&key) {
            // The same song again in one play session (repeat one): from near its end back to its
            // first half is a new play.
            Some(p) if p.item == n.item && p.scrobbled && went_back(&p, n.position_ms) => {
                let p = fresh(meta);
                out.push(Action::NowPlaying(n.user, p.meta.clone()));
                p
            }
            Some(mut p) if p.item == n.item => {
                let wall = (n.at_ms - p.last_at).max(0);
                let moved = (n.position_ms - p.last_pos).max(0);
                p.listened_ms += wall.min(moved);
                p.last_pos = n.position_ms.max(0);
                p.last_at = n.at_ms;
                p.progressed |= n.phase == PlayPhase::Progress;
                p
            }
            _ => {
                // No start seen (the server restarted, or the client skips it).
                if n.phase == PlayPhase::Progress && !n.paused {
                    out.push(Action::NowPlaying(n.user, meta.clone()));
                }
                fresh(meta)
            }
        };
        if n.phase == PlayPhase::Stop && !p.progressed {
            // Clients that send no progress: what the clock allows, bounded by the position.
            let by_clock = (n.at_ms - p.started_ms).max(0).min(n.position_ms.max(0));
            p.listened_ms = p.listened_ms.max(by_clock);
        }
        if !p.scrobbled && needed_ms(p.meta.duration_ms).is_some_and(|need| p.listened_ms >= need) {
            p.scrobbled = true;
            out.push(Action::Scrobble(
                n.user,
                Listen {
                    meta: p.meta.clone(),
                    listened_at: p.started_ms.div_euclid(1000),
                },
            ));
        }
        if n.phase != PlayPhase::Stop {
            self.plays.insert(key, p);
        }
        out
    }

    /// A finished play told afterwards. It belongs to the play this device began when it was not
    /// heard before that; else it is one of an offline day and leaves the running play alone.
    fn heard(&mut self, n: &PlayNote, meta: TrackMeta, at: i64) -> Vec<Action> {
        let key = (n.user, n.device);
        let begun = self
            .plays
            .get(&key)
            .filter(|p| p.item == n.item && at >= p.started_ms - SAME_PLAY_MS)
            .map(|p| (p.started_ms, p.scrobbled));
        if begun.is_some() {
            self.plays.remove(&key);
        }
        if begun.is_some_and(|(_, sent)| sent) || meta.duration_ms.is_some_and(|d| d < MIN_TRACK_MS)
        {
            return Vec::new();
        }
        let started = begun.map_or(at, |(t, _)| t);
        vec![Action::Scrobble(
            n.user,
            Listen {
                meta,
                listened_at: started.div_euclid(1000),
            },
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    fn meta(d: Option<i64>) -> TrackMeta {
        TrackMeta {
            artist: "A".into(),
            title: "T".into(),
            album: None,
            track_no: None,
            duration_ms: d,
            mbid_track: None,
            mbid_artist: None,
            mbid_release: None,
        }
    }

    fn note(phase: PlayPhase, pos: i64, at: i64) -> PlayNote {
        PlayNote {
            user: id(1),
            device: id(2),
            item: id(3),
            phase,
            position_ms: pos,
            paused: false,
            duration_ms: Some(200_000),
            at_ms: at,
            heard_at: None,
        }
    }

    fn heard(at: i64, now: i64) -> PlayNote {
        PlayNote {
            heard_at: Some(at),
            ..note(PlayPhase::Stop, 200_000, now)
        }
    }

    #[test]
    fn a_play_told_afterwards_counts_once_with_its_own_time() {
        // An app says "now playing" and, at half of the song, "heard" with the time it began.
        let mut t = Tracker::default();
        t.feed(&note(PlayPhase::Start, 0, 1_000_000), meta(None));
        let a = t.feed(&heard(1_000_500, 1_100_000), meta(None));
        assert!(matches!(a.as_slice(), [Action::Scrobble(_, l)] if l.listened_at == 1000));
        // Without a start, hours later, in the middle of the same song playing now.
        t.feed(&note(PlayPhase::Start, 0, 90_000_000), meta(None));
        let a = t.feed(&heard(5_000_000, 90_010_000), meta(None));
        assert!(matches!(a.as_slice(), [Action::Scrobble(_, l)] if l.listened_at == 5000));
        assert_eq!(t.len(), 1, "what plays now goes on");
        // The running play counted by its reports: the same play told again adds nothing.
        t.feed(&note(PlayPhase::Progress, 110_000, 90_110_000), meta(None));
        assert!(
            t.feed(&heard(90_000_000, 90_200_000), meta(None))
                .is_empty()
        );
    }

    #[test]
    fn a_song_on_repeat_counts_every_time() {
        let mut t = Tracker::default();
        t.feed(&note(PlayPhase::Start, 0, 0), meta(None));
        let mut n = 0;
        for i in 1..=40 {
            let at = i * 10_000;
            let pos = at % 200_000;
            n += t
                .feed(&note(PlayPhase::Progress, pos, at), meta(None))
                .iter()
                .filter(|a| matches!(a, Action::Scrobble(..)))
                .count();
        }
        assert_eq!(n, 2);
    }

    #[test]
    fn rule_is_half_or_four_minutes_and_never_under_thirty_seconds() {
        assert_eq!(needed_ms(Some(29_999)), None);
        assert_eq!(needed_ms(Some(30_000)), Some(15_000));
        assert_eq!(needed_ms(Some(200_000)), Some(100_000));
        assert_eq!(needed_ms(Some(900_000)), Some(240_000));
        assert_eq!(needed_ms(None), Some(240_000));
    }

    #[test]
    fn scrobbles_once_when_half_is_listened() {
        let mut t = Tracker::default();
        let a = t.feed(&note(PlayPhase::Start, 0, 1_000_000), meta(None));
        assert!(matches!(a.as_slice(), [Action::NowPlaying(..)]));
        assert!(
            t.feed(&note(PlayPhase::Progress, 50_000, 1_050_000), meta(None))
                .is_empty()
        );
        let a = t.feed(&note(PlayPhase::Progress, 100_000, 1_100_000), meta(None));
        assert!(matches!(a.as_slice(), [Action::Scrobble(_, l)] if l.listened_at == 1000));
        assert!(
            t.feed(&note(PlayPhase::Progress, 150_000, 1_150_000), meta(None))
                .is_empty()
        );
        assert!(
            t.feed(&note(PlayPhase::Stop, 160_000, 1_160_000), meta(None))
                .is_empty()
        );
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn seeking_forward_and_pausing_do_not_count() {
        let mut t = Tracker::default();
        t.feed(&note(PlayPhase::Start, 0, 0), meta(None));
        // Seek to 190 s after 10 s of wall time: only 10 s count.
        assert!(
            t.feed(&note(PlayPhase::Progress, 190_000, 10_000), meta(None))
                .is_empty()
        );
        // Paused for a long while: the position does not move.
        assert!(
            t.feed(&note(PlayPhase::Progress, 190_000, 900_000), meta(None))
                .is_empty()
        );
        assert!(
            t.feed(&note(PlayPhase::Stop, 190_000, 901_000), meta(None))
                .is_empty()
        );
    }

    #[test]
    fn stop_without_progress_uses_the_clock() {
        let mut t = Tracker::default();
        t.feed(&note(PlayPhase::Start, 0, 0), meta(None));
        let a = t.feed(&note(PlayPhase::Stop, 150_000, 150_000), meta(None));
        assert!(matches!(a.as_slice(), [Action::Scrobble(..)]));
    }

    #[test]
    fn a_short_track_never_scrobbles_and_a_second_start_replaces_the_first() {
        let mut t = Tracker::default();
        let mut n = note(PlayPhase::Start, 0, 0);
        n.duration_ms = Some(20_000);
        t.feed(&n, meta(None));
        let mut n = note(PlayPhase::Stop, 20_000, 20_000);
        n.duration_ms = Some(20_000);
        assert!(t.feed(&n, meta(None)).is_empty());
        t.feed(&note(PlayPhase::Start, 0, 0), meta(None));
        t.feed(&note(PlayPhase::Start, 0, 5_000), meta(None));
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn progress_without_start_announces_now_playing_once() {
        let mut t = Tracker::default();
        let a = t.feed(&note(PlayPhase::Progress, 30_000, 30_000), meta(None));
        assert!(matches!(a.as_slice(), [Action::NowPlaying(..)]));
        assert!(
            t.feed(&note(PlayPhase::Progress, 40_000, 40_000), meta(None))
                .is_empty()
        );
    }
}
