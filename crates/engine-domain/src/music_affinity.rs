//! Similar music from the person's own data (migration 0049): artist neighbours and tracks that
//! get played together, built from the library and the play log. See `engine-core`
//! `music_affinity`.

use crate::{Id, Result};

/// How many rows one rebuild wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AffinityCounts {
    pub artist_pairs: usize,
    pub track_pairs: usize,
}

pub trait MusicAffinityRepo: Send + Sync {
    /// Rebuilds the local rows of both tables from the library and the last 365 days of plays.
    fn rebuild(&self, now: i64) -> Result<AffinityCounts>;
    /// Neighbour artists with a weight 0..1, best first (at most 20).
    fn related_artists(&self, artist: Id) -> Result<Vec<(Id, f32)>>;
    /// Tracks played with this one, weight 0..1 (log-scaled count), best first.
    fn colisten(&self, track: Id) -> Result<Vec<(Id, f32)>>;
    /// The tracks the person started last (newest first, distinct, at most `limit` events).
    fn recent_tracks(&self, user: Id, limit: u32) -> Result<Vec<Id>>;
    /// Tracks the person stopped under 20 % of their length within the last 90 days.
    fn early_skips(&self, user: Id, now: i64) -> Result<Vec<Id>>;
    /// Changes whenever the track list or the person's play data changes:
    /// (newest item rev, track count, newest user-data rev).
    fn pool_stamp(&self, user: Id) -> Result<(i64, i64, i64)>;
}
