use engine_domain::Id;
use serde::{Deserialize, Serialize};

/// What the services want to know about a track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackMeta {
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub track_no: Option<u32>,
    pub duration_ms: Option<i64>,
    pub mbid_track: Option<String>,
    pub mbid_artist: Option<String>,
    pub mbid_release: Option<String>,
}

/// One finished listen: the track and when it started (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listen {
    #[serde(flatten)]
    pub meta: TrackMeta,
    pub listened_at: i64,
}

/// Finds the tags of a track item (the server reads the store). Blocking.
pub trait TrackLookup: Send + Sync {
    /// `None` when the item is no track or has no artist or title.
    fn track(&self, item: Id) -> Option<TrackMeta>;
}
