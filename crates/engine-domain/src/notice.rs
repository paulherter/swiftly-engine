//! The inbox ("Mitteilungen"): one row per person and event, kept 90 days. The engine
//! stores no prose: a row has a text key and arguments; the apps and the web render the words.
//! Per-person settings say which events reach the inbox and which raise an alert. Device rows
//! authenticate the notice stream of an app. An iPhone may add a relay handle and its public key, so
//! a notice reaches it with the app closed; the engine never sees the Apple push token itself.

use crate::{Id, NotifyEvent, Result};

/// How long notices stay (a day count in ms).
pub const NOTICE_KEEP_MS: i64 = 90 * 86_400_000;

/// The text key of an event: `notice.<event>`. Apps render it from this key and `args`.
pub fn title_key(event: NotifyEvent) -> String {
    format!("notice.{}", event.as_str())
}

/// A stored notice. `id` grows with every insert and is never reused: it is the `after=` cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: i64,
    pub user_id: Id,
    pub event: NotifyEvent,
    pub item_id: Option<Id>,
    pub request_id: Option<Id>,
    pub issue_id: Option<Id>,
    pub title_key: String,
    /// Names, counts, numbers for the text (no sentence).
    pub args: serde_json::Value,
    pub created_at: i64,
    pub read_at: Option<i64>,
}

/// A notice to write.
#[derive(Debug, Clone, PartialEq)]
pub struct NewNotice {
    pub user_id: Id,
    pub event: NotifyEvent,
    pub item_id: Option<Id>,
    pub request_id: Option<Id>,
    pub issue_id: Option<Id>,
    pub args: serde_json::Value,
    pub created_at: i64,
}

/// One person's choice for one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoticePref {
    pub event: NotifyEvent,
    /// The notice goes into the inbox.
    pub inbox: bool,
    /// The app may raise an alert for it.
    pub alert: bool,
}

impl NoticePref {
    pub fn default_for(event: NotifyEvent) -> NoticePref {
        NoticePref {
            event,
            inbox: true,
            alert: event.alert_by_default(),
        }
    }
}

/// Every notice event with the person's stored choice, else the default.
pub fn effective_prefs(stored: &[NoticePref]) -> Vec<NoticePref> {
    NotifyEvent::NOTICE_EVENTS
        .into_iter()
        .map(|e| {
            stored
                .iter()
                .find(|p| p.event == e)
                .copied()
                .unwrap_or_else(|| NoticePref::default_for(e))
        })
        .collect()
}

/// An app installation that listens to the notice stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeDevice {
    pub id: Id,
    pub user_id: Id,
    /// `ios`, `android`, `web`, ...
    pub platform: String,
    /// `ios-player`, `ios-music`, ...
    pub app: String,
    pub name: String,
    /// Hash of the device token (the token itself is shown once and never stored).
    pub token_hash: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    /// Language of the texts (`de`, `en-GB`, ...); `None` = the request's language, else German.
    pub lang: Option<String>,
    /// The sign-in this installation belongs to; when that ends, the row goes with it.
    pub session_id: Option<Id>,
    pub push: Option<DevicePush>,
    /// The newest notice the app said it has, and when it said so. 0 = none yet.
    pub delivered_upto: i64,
    pub delivered_at: Option<i64>,
}

/// How a phone is reached through the relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePush {
    /// The relay's handle for this phone and this engine.
    pub handle: String,
    /// The phone's X25519 public key, base64url without padding.
    pub key: String,
    /// When the app sent the two (Unix ms).
    pub set_at: i64,
}

/// One notice on its way to one phone.
#[derive(Debug, Clone, PartialEq)]
pub struct PushJob {
    pub notice: Notice,
    pub device: NoticeDevice,
    /// Failed attempts so far.
    pub attempt: u32,
    /// The encrypted message, made once: every attempt sends the same one.
    pub envelope: Option<String>,
}

/// Device rows not seen for this long are removed.
pub const DEVICE_KEEP_MS: i64 = 90 * 86_400_000;
/// The relay never asks for a longer wait; a later end is from before the clock was set back.
pub const PUSH_HOLD_MAX_MS: i64 = 86_400_000;
/// How long an open app has to say "I have it" before a push goes out.
pub const PUSH_GRACE_MS: i64 = 3_000;
/// Most app installations one person can have; the one unseen for longest goes first.
pub const DEVICES_PER_PERSON: u32 = 50;

/// What a notice about a request or an issue speaks of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeSubject {
    /// Whose request or issue it is now.
    pub owner: Id,
    /// The library's items of that title, missing ones too.
    pub copies: Vec<Id>,
}

pub trait NoticeRepo: Send + Sync {
    /// Writes a notice. `None` when the same event for the same request of that user exists
    /// (a state that is announced twice makes one row).
    fn insert(&self, n: &NewNotice) -> Result<Option<Notice>>;
    /// Newest first.
    fn list_recent(&self, user: Id, limit: u32) -> Result<Vec<Notice>> {
        self.list_before(user, i64::MAX, limit)
    }
    /// Newest first, only ids below `before`.
    fn list_before(&self, user: Id, before: i64, limit: u32) -> Result<Vec<Notice>>;
    /// Oldest first, only ids above `after`.
    fn list_after(&self, user: Id, after: i64, limit: u32) -> Result<Vec<Notice>>;
    fn unread_count(&self, user: Id) -> Result<u32>;
    fn unread(&self, user: Id) -> Result<Vec<Notice>>;
    /// When the person got notices of this event, `since` to `now`, oldest first.
    fn times(&self, user: Id, event: NotifyEvent, since: i64, now: i64) -> Result<Vec<i64>>;
    /// Marks these notices read (already read ones keep their time). `NotFound` when one of
    /// the ids is not the user's; then nothing changes.
    fn mark_read(&self, user: Id, ids: &[i64], at: i64) -> Result<()>;
    /// Takes these notices out of the person's list for good; the same state announced again brings none back.
    /// `NotFound` when one of the ids is not the user's; then nothing changes.
    fn remove(&self, user: Id, ids: &[i64], at: i64) -> Result<()>;
    /// Marks every unread notice of the user read; returns how many.
    fn mark_all_read(&self, user: Id, at: i64) -> Result<u32>;
    /// Deletes notices created before `before` (Unix ms); returns how many.
    fn prune_before(&self, before: i64) -> Result<u32>;

    /// The stored choices (events never set are missing).
    fn prefs(&self, user: Id) -> Result<Vec<NoticePref>>;
    fn set_prefs(&self, user: Id, prefs: &[NoticePref]) -> Result<()>;

    /// A second row of the same sign-in replaces the first (an app that registers again must not
    /// get every notice twice); over [`DEVICES_PER_PERSON`] the least recently seen one goes.
    fn add_device(&self, d: &NoticeDevice) -> Result<()>;
    fn devices(&self, user: Id) -> Result<Vec<NoticeDevice>>;
    /// `NotFound` when the device is not the user's.
    fn delete_device(&self, user: Id, id: Id) -> Result<()>;
    fn device_by_token(&self, token_hash: &str) -> Result<Option<NoticeDevice>>;
    fn touch_device(&self, id: Id, at: i64) -> Result<()>;
    fn device_by_session(&self, session: Id) -> Result<Option<NoticeDevice>>;
    /// Removes rows unseen since `before` whose sign-in was not used since then either.
    fn prune_devices_before(&self, before: i64) -> Result<u32>;
    fn set_device_lang(&self, user: Id, id: Id, lang: Option<&str>) -> Result<()>;
    /// Sets or clears the push fields. `NotFound` when the device is not the user's. Messages that
    /// wait are encrypted again (the key may be another one); clearing drops them. With another handle
    /// they are due at once, without the wait the relay asked for the old one.
    fn set_device_push(&self, user: Id, id: Id, push: Option<&DevicePush>) -> Result<()>;
    /// Clears the push fields and what waits, only while they still hold `handle`.
    fn forget_device_push(&self, id: Id, handle: &str) -> Result<()>;
    /// The app has notice `id`: it goes neither to the relay nor to a later stream any more. `false`
    /// when the notice is not one of that person's.
    fn ack_device(&self, device: Id, id: i64, at: i64) -> Result<bool>;
    /// [`NoticeRepo::ack_device`] for exactly these notices of the person; others are passed over.
    fn ack_read(&self, device: Id, ids: &[i64], at: i64) -> Result<()>;

    /// These were hidden when the app's cursor passed them: they are kept for the day they open.
    fn withhold(&self, device: Id, ids: &[i64]) -> Result<()>;
    /// What was withheld from this app and neither confirmed nor read since, oldest first.
    fn withheld(&self, device: Id) -> Result<Vec<Notice>>;

    /// Queues a notice for every phone of its person that has push fields; returns how many.
    /// A phone that is held ([`NoticeRepo::hold_pushes`]) gets it when that ends.
    fn queue_push(&self, user: Id, notice: i64, now: i64, next_at: i64) -> Result<u32>;
    /// What is due at `now`, ordered by (notice, device), only after the given pair. Nothing waits
    /// longer than [`PUSH_HOLD_MAX_MS`] (`still_waits`).
    fn due_pushes(&self, now: i64, after: Option<(i64, Id)>, limit: u32) -> Result<Vec<(i64, Id)>>;
    fn push_job(&self, notice: i64, device: Id) -> Result<Option<PushJob>>;
    /// The earliest time after `now` at which something is due.
    fn next_push_after(&self, now: i64) -> Result<Option<i64>>;
    /// Keeps the message made for `to`. `false` when it is no longer queued or the phone has another
    /// key, handle or language by now: then it was made for a phone that is no more.
    fn save_push_envelope(&self, notice: i64, to: &NoticeDevice, envelope: &str) -> Result<bool>;
    fn retry_push(&self, notice: i64, device: Id, attempt: u32, next_at: i64) -> Result<()>;
    /// Nothing goes to this phone before `until`, also what is queued later.
    fn hold_pushes(&self, device: Id, until: i64) -> Result<()>;
    /// Another relay: no wait and no failed attempt of the last one counts any more.
    fn forget_holds(&self, now: i64) -> Result<()>;
    fn drop_push(&self, notice: i64, device: Id) -> Result<()>;
    /// Drops what was queued before `before`.
    fn drop_pushes_before(&self, before: i64) -> Result<u32>;
}
