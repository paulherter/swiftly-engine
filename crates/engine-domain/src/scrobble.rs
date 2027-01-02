//! Scrobbling (D14): each person may link ListenBrainz and Last.fm. The linked secret (a
//! ListenBrainz user token, a Last.fm session key) is stored sealed. A finished listen goes into
//! a durable queue first and is sent from there with retry, so a dead service never costs a listen
//! and never blocks playback.

use crate::{Id, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrobbleService {
    ListenBrainz,
    LastFm,
}

impl ScrobbleService {
    pub const ALL: [ScrobbleService; 2] = [ScrobbleService::ListenBrainz, ScrobbleService::LastFm];

    pub fn as_str(self) -> &'static str {
        match self {
            ScrobbleService::ListenBrainz => "listenbrainz",
            ScrobbleService::LastFm => "lastfm",
        }
    }

    /// The name people know.
    pub fn label(self) -> &'static str {
        match self {
            ScrobbleService::ListenBrainz => "ListenBrainz",
            ScrobbleService::LastFm => "Last.fm",
        }
    }

    pub fn parse(s: &str) -> Option<ScrobbleService> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrobbleAccount {
    pub user_id: Id,
    pub service: ScrobbleService,
    /// The token or session key, sealed with the master key (never the plain text).
    pub secret_sealed: Vec<u8>,
    /// The name at the service, when known.
    pub username: Option<String>,
    /// Off after the service refused the secret: the person links again.
    pub enabled: bool,
    pub linked_at: i64,
    pub last_ok_at: Option<i64>,
    pub last_error: Option<String>,
}

/// One listen waiting to be sent to one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrobbleJob {
    pub id: Id,
    pub user_id: Id,
    pub service: ScrobbleService,
    /// The listen as JSON (see `engine-scrobble`).
    pub payload: String,
    pub attempts: u32,
    pub next_at: i64,
    pub created_at: i64,
    pub last_error: Option<String>,
}

/// The longest wait before a listen is sent again (1 h).
pub const SCROBBLE_WAIT_MAX_MS: i64 = 3_600_000;

pub trait ScrobbleRepo: Send + Sync {
    fn scrobble_accounts(&self, user: Id) -> Result<Vec<ScrobbleAccount>>;
    fn scrobble_account(
        &self,
        user: Id,
        service: ScrobbleService,
    ) -> Result<Option<ScrobbleAccount>>;
    /// Inserts or replaces the link of this person and service.
    fn scrobble_put_account(&self, a: &ScrobbleAccount) -> Result<()>;
    fn scrobble_set_state(
        &self,
        user: Id,
        service: ScrobbleService,
        enabled: bool,
        ok_at: Option<i64>,
        error: Option<&str>,
    ) -> Result<()>;
    /// Removes the link and every queued listen of it.
    fn scrobble_delete_account(&self, user: Id, service: ScrobbleService) -> Result<()>;
    fn queue_push(&self, job: &ScrobbleJob) -> Result<()>;
    /// Jobs that do not wait any more (`still_waits` with [`SCROBBLE_WAIT_MAX_MS`]), oldest first.
    fn queue_due(&self, now: i64, limit: u32) -> Result<Vec<ScrobbleJob>>;
    /// The earliest `next_at` of any job.
    fn queue_next_at(&self) -> Result<Option<i64>>;
    fn queue_retry(&self, id: Id, attempts: u32, next_at: i64, error: &str) -> Result<()>;
    fn queue_done(&self, id: Id) -> Result<()>;
    fn queue_pending(&self, user: Id, service: ScrobbleService) -> Result<u32>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayPhase {
    Start,
    Progress,
    Stop,
}

/// What the player reported for a music track (the core sends it for tracks only).
#[derive(Debug, Clone)]
pub struct PlayNote {
    pub user: Id,
    pub device: Id,
    pub item: Id,
    pub phase: PlayPhase,
    pub position_ms: i64,
    pub paused: bool,
    /// The probed length, else the metadata runtime.
    pub duration_ms: Option<i64>,
    pub at_ms: i64,
    /// A finished play an app hands in afterwards: when it was heard. It counts by itself, whatever
    /// the reports before it say.
    pub heard_at: Option<i64>,
}

/// Hears every report of a music track, from every play path. Must return at once.
pub trait PlaySink: Send + Sync {
    fn play(&self, note: PlayNote);
}
