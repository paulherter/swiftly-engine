//! Notification targets (HOOK-1): where the engine tells people what happens (a webhook) and which events each target wants. The address of a target
//! is a secret: only its sealed form and a masked hint are stored here.

use crate::{Id, Result};

/// How a target is spoken to. Only the generic webhook exists; every other service is left to
/// automations behind it (Home Assistant, n8n, ...). Old rows of a kind that was removed
/// (`discord`, `ntfy`, ...) stay in the database and are skipped when loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    /// A POST with a JSON body (Jellyfin-webhook-like fields).
    Webhook,
}

impl NotifyKind {
    pub const ALL: [NotifyKind; 1] = [NotifyKind::Webhook];

    pub fn as_str(self) -> &'static str {
        match self {
            NotifyKind::Webhook => "webhook",
        }
    }

    pub fn parse(s: &str) -> Option<NotifyKind> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// What a target can ask to hear about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NotifyEvent {
    /// New titles after a scan (one message per scan and series).
    ItemAdded,
    PlaybackStart,
    PlaybackStop,
    SignInFailed,
    /// A problem on the health board.
    ServerHealth,
    /// The server was updated to a new version.
    ServerUpdate,
    RequestApproved,
    RequestAvailable,
    /// A new request waits for a manager.
    RequestPending,
    RequestDeclined,
    /// Radarr/Sonarr refused the request or is down.
    RequestFailed,
    /// A request was approved at once because its user may auto-approve.
    RequestAutoApproved,
    /// A request an auto-request rule made (Seerr `MEDIA_AUTO_REQUESTED`).
    RequestAutoRequested,
    IssueCreated,
    IssueComment,
    IssueResolved,
    IssueReopened,
    /// A music request was approved (own area, apart from the video requests).
    MusicRequestApproved,
    MusicRequestAvailable,
    MusicRequestDeclined,
    MusicRequestFailed,
    /// A new music request waits for somebody who decides about music (inbox only).
    MusicRequestPending,
    /// New episodes of a series the user follows (in progress or favourite).
    NewEpisode,
    /// A scan added an album by an artist the person follows.
    NewAlbum,
    /// A newer engine version exists (inbox only, for administrators).
    UpdateAvailable,
    /// People who came from another server wait for their first password (inbox only, for
    /// administrators, written by the update that closed their accounts). Not a setting.
    PasswordNeeded,
    /// A plugin tells somebody something. Not a setting: the switch is the plugin's.
    PluginMessage,
    /// Last.fm, ListenBrainz or Simkl does not accept the person's link any more (told once). Not a setting.
    AccountRefused,
    /// Somebody asks an administrator to delete a title (inbox only, like the two after it).
    DeleteRequestPending,
    /// It was deleted.
    DeleteRequestDone,
    DeleteRequestDeclined,
    /// The test notice a person sends to their own phone. Not a setting.
    Test,
}

impl NotifyEvent {
    /// What a person's inbox (`notice`) may hold. The webhook targets only pick from [`Self::ALL`].
    pub const NOTICE_EVENTS: [NotifyEvent; 19] = [
        NotifyEvent::RequestApproved,
        NotifyEvent::RequestAvailable,
        NotifyEvent::RequestDeclined,
        NotifyEvent::RequestFailed,
        NotifyEvent::RequestPending,
        NotifyEvent::MusicRequestApproved,
        NotifyEvent::MusicRequestAvailable,
        NotifyEvent::MusicRequestDeclined,
        NotifyEvent::MusicRequestFailed,
        NotifyEvent::MusicRequestPending,
        NotifyEvent::IssueCreated,
        NotifyEvent::IssueComment,
        NotifyEvent::IssueResolved,
        NotifyEvent::NewEpisode,
        NotifyEvent::NewAlbum,
        NotifyEvent::UpdateAvailable,
        NotifyEvent::DeleteRequestPending,
        NotifyEvent::DeleteRequestDone,
        NotifyEvent::DeleteRequestDeclined,
    ];

    /// The inbox event of a string, `None` for webhook-only events.
    pub fn parse_notice(s: &str) -> Option<NotifyEvent> {
        Self::NOTICE_EVENTS.into_iter().find(|k| k.as_str() == s)
    }

    /// The event of a stored row: every notice event, and the four nobody can switch off.
    pub fn parse_stored(s: &str) -> Option<NotifyEvent> {
        Self::parse_notice(s).or([
            NotifyEvent::PasswordNeeded,
            NotifyEvent::PluginMessage,
            NotifyEvent::AccountRefused,
            NotifyEvent::Test,
        ]
        .into_iter()
        .find(|k| k.as_str() == s))
    }

    /// About a title somebody wants deleted: the `request_id` of its rows is the id of that entry.
    pub fn is_delete_request(self) -> bool {
        matches!(
            self,
            NotifyEvent::DeleteRequestPending
                | NotifyEvent::DeleteRequestDone
                | NotifyEvent::DeleteRequestDeclined
        )
    }

    /// Does this event raise an alert (a local notification in the app) unless the person
    /// switched it off? The inbox row is made for every notice event regardless.
    pub fn alert_by_default(self) -> bool {
        matches!(
            self,
            NotifyEvent::RequestAvailable
                | NotifyEvent::RequestPending
                | NotifyEvent::MusicRequestAvailable
                | NotifyEvent::MusicRequestPending
                | NotifyEvent::IssueResolved
                | NotifyEvent::DeleteRequestPending
                | NotifyEvent::DeleteRequestDone
                | NotifyEvent::DeleteRequestDeclined
                | NotifyEvent::NewEpisode
                | NotifyEvent::NewAlbum
                | NotifyEvent::PluginMessage
                | NotifyEvent::Test
        )
    }

    /// The events a webhook target can ask for.
    pub const ALL: [NotifyEvent; 17] = [
        NotifyEvent::ItemAdded,
        NotifyEvent::PlaybackStart,
        NotifyEvent::PlaybackStop,
        NotifyEvent::SignInFailed,
        NotifyEvent::ServerHealth,
        NotifyEvent::ServerUpdate,
        NotifyEvent::RequestApproved,
        NotifyEvent::RequestAvailable,
        NotifyEvent::RequestPending,
        NotifyEvent::RequestDeclined,
        NotifyEvent::RequestFailed,
        NotifyEvent::RequestAutoApproved,
        NotifyEvent::RequestAutoRequested,
        NotifyEvent::IssueCreated,
        NotifyEvent::IssueComment,
        NotifyEvent::IssueResolved,
        NotifyEvent::IssueReopened,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NotifyEvent::ItemAdded => "item_added",
            NotifyEvent::PlaybackStart => "playback_start",
            NotifyEvent::PlaybackStop => "playback_stop",
            NotifyEvent::SignInFailed => "sign_in_failed",
            NotifyEvent::ServerHealth => "server_health",
            NotifyEvent::ServerUpdate => "server_update",
            NotifyEvent::RequestApproved => "request_approved",
            NotifyEvent::RequestAvailable => "request_available",
            NotifyEvent::RequestPending => "request_pending",
            NotifyEvent::RequestDeclined => "request_declined",
            NotifyEvent::RequestFailed => "request_failed",
            NotifyEvent::RequestAutoApproved => "request_auto_approved",
            NotifyEvent::RequestAutoRequested => "request_auto_requested",
            NotifyEvent::IssueCreated => "issue_created",
            NotifyEvent::IssueComment => "issue_comment",
            NotifyEvent::IssueResolved => "issue_resolved",
            NotifyEvent::IssueReopened => "issue_reopened",
            NotifyEvent::MusicRequestApproved => "music_request_approved",
            NotifyEvent::MusicRequestAvailable => "music_request_available",
            NotifyEvent::MusicRequestDeclined => "music_request_declined",
            NotifyEvent::MusicRequestFailed => "music_request_failed",
            NotifyEvent::MusicRequestPending => "music_request_pending",
            NotifyEvent::NewEpisode => "new_episode",
            NotifyEvent::NewAlbum => "new_album",
            NotifyEvent::UpdateAvailable => "update_available",
            NotifyEvent::PasswordNeeded => "password_needed",
            NotifyEvent::PluginMessage => "plugin_message",
            NotifyEvent::AccountRefused => "account_refused",
            NotifyEvent::DeleteRequestPending => "delete_request_pending",
            NotifyEvent::DeleteRequestDone => "delete_request_done",
            NotifyEvent::DeleteRequestDeclined => "delete_request_declined",
            NotifyEvent::Test => "test",
        }
    }

    /// Seerr's `Notification` bit (`server/lib/notifications/index.ts`), so an imported agent's
    /// `types` mask maps 1:1. `None` for the events only we have. `TEST` (32) is no event.
    pub fn seerr_bit(self) -> Option<u32> {
        Some(match self {
            NotifyEvent::RequestPending => 2,
            NotifyEvent::RequestApproved => 4,
            NotifyEvent::RequestAvailable => 8,
            NotifyEvent::RequestFailed => 16,
            NotifyEvent::RequestDeclined => 64,
            NotifyEvent::RequestAutoApproved => 128,
            NotifyEvent::IssueCreated => 256,
            NotifyEvent::IssueComment => 512,
            NotifyEvent::IssueResolved => 1024,
            NotifyEvent::IssueReopened => 2048,
            NotifyEvent::RequestAutoRequested => 4096,
            _ => return None,
        })
    }

    /// The events a Seerr `types` mask names (unknown bits and the test bit are dropped).
    pub fn from_seerr_mask(mask: u32) -> Vec<NotifyEvent> {
        Self::ALL
            .into_iter()
            .filter(|e| e.seerr_bit().is_some_and(|b| mask & b != 0))
            .collect()
    }

    /// The Seerr mask of a list of events (events without a Seerr bit add nothing).
    pub fn to_seerr_mask(events: &[NotifyEvent]) -> u32 {
        events
            .iter()
            .filter_map(|e| e.seerr_bit())
            .fold(0, |a, b| a | b)
    }

    /// May a user's own target listen to this? Only what concerns requests and issues.
    pub fn for_users(self) -> bool {
        self.seerr_bit().is_some()
    }

    /// Aimed at the people who manage requests or issues (the user whose request or issue it is
    /// hears the other events).
    pub fn for_managers(self) -> bool {
        matches!(
            self,
            NotifyEvent::RequestPending
                | NotifyEvent::RequestFailed
                | NotifyEvent::RequestAutoApproved
                | NotifyEvent::RequestAutoRequested
                | NotifyEvent::IssueCreated
        )
    }

    /// A webhook event of a string (the inbox-only events are not among them).
    pub fn parse(s: &str) -> Option<NotifyEvent> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// One stored target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyTarget {
    pub id: Id,
    pub name: String,
    pub kind: NotifyKind,
    /// The user whose own target this is (`None` = an admin's server target).
    pub user_id: Option<Id>,
    /// The secret, sealed (never the plain text): the address.
    pub url_sealed: Vec<u8>,
    /// What the admin may see of the address, for example `https://hooks.example.com/…ab12`.
    pub url_hint: String,
    pub events: Vec<NotifyEvent>,
    pub enabled: bool,
    /// Language of the texts: `en` or `de`.
    pub language: String,
    /// Public address of this server, used for poster links in the webhook body.
    pub poster_base: Option<String>,
    /// Result of the last delivery (Unix ms, ok, short text without the address).
    pub last_at: Option<i64>,
    pub last_ok: Option<bool>,
    pub last_message: Option<String>,
    pub created_at: i64,
}

pub trait NotifyRepo: Send + Sync {
    fn list(&self) -> Result<Vec<NotifyTarget>>;
    fn get(&self, id: Id) -> Result<Option<NotifyTarget>>;
    fn insert(&self, t: &NotifyTarget) -> Result<()>;
    /// Replaces everything but the last-delivery columns.
    fn update(&self, t: &NotifyTarget) -> Result<()>;
    /// `NotFound` when the id is unknown.
    fn delete(&self, id: Id) -> Result<()>;
    fn record_result(&self, id: Id, at: i64, ok: bool, message: &str) -> Result<()>;
}
