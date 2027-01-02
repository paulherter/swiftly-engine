//! The inbox service: turns what happens (requests, music requests, issues, new
//! episodes, finished recordings) into one `notice` row per person who should hear about it,
//! and serves the person's own list, settings and devices. Rows hold a text key and arguments,
//! never prose. Nothing here talks to a server outside the engine; a notice that raises an alert is
//! handed to the queue of [`Relay`], which does.
//!
//! Who gets a row:
//! - `Request*` and `MusicRequest*` (approved, available, declined, failed): the owner, unless
//!   the owner made the change themselves (an auto-approved request).
//! - `RequestPending`, `MusicRequestPending`: the people who manage those requests (not the requester).
//! - `RequestFailed`: them too, with the reason; the requester hears it without.
//! - `IssueCreated`: the people who manage issues (not the reporter).
//! - `IssueComment`: the reporter, or, when the reporter wrote it, the managers (never the author).
//! - `IssueResolved`: the reporter (not when they resolved it themselves).
//! - `DeleteRequestPending`: the people who manage requests (not who asked). `DeleteRequestDone`, `DeleteRequestDeclined`:
//!   everybody who asked, but not whoever decided.
//! - `NewEpisode`: users with the series as a favourite or in progress, for the episodes they may see.
//! - `NewAlbum`: users who follow the album's artist (one notice per artist and scan), for the albums
//!   they may see.
//! - `UpdateAvailable`: the administrators, once per new engine version.
//!
//! What a row tells is asked again whenever it is read or sent ([`NoticeFacts::may_see`]). A row whose
//! title is closed to the person, or whose right they lost, is hidden and not deleted: it is back when
//! that changes. A push of it waits as outside the person's hours, for a day at most.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::delete_asks::{DeleteAsk, DeleteAskState};
use engine_domain::issues::IssueChange;
use engine_domain::notice::{
    DevicePush, NOTICE_KEEP_MS, NewNotice, Notice, NoticeDevice, NoticePref, NoticeRepo,
    effective_prefs,
};
use engine_domain::requests::{RequestState, was_removed};
use engine_domain::{EngineError, Event, EventSink, Id, ItemKind, NotifyEvent, Result, ScanState};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::envelope;
use crate::relay::Relay;
use crate::worker::Lookup;

/// The facts of a music request.
#[derive(Debug, Clone)]
pub struct MusicBrief {
    pub state: RequestState,
    pub owner: Id,
    pub approved_by: Option<Id>,
    pub title: String,
    pub artist: Option<String>,
    /// `artist`, `album` or `track`.
    pub kind: String,
    pub error: Option<String>,
}

/// What a notice is about as it is right now, for its picture and its page. Never stored: old rows have it too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeAbout {
    /// `movie`, `series`, `artist`, `album` or `track`.
    pub kind: &'static str,
    /// The title in the library, once it is here and the person may open it. Of a song it is the album.
    pub item: Option<Id>,
    /// The mark of its picture there.
    pub tag: Option<String>,
    pub tmdb_id: Option<i64>,
    pub mbid: Option<String>,
    /// The poster of the request at TMDB (`/abc.jpg`).
    pub poster: Option<String>,
}

/// Who is who, read from the database (blocking calls).
pub trait NoticeFacts: Send + Sync {
    /// Of these titles the ones the person may see right now. An unknown title and a failed read are
    /// not among them.
    fn open_titles(&self, user: Id, titles: &[Id]) -> HashSet<Id>;
    /// Of these new titles one is still to be read: who may hear of it is not known yet.
    fn unread(&self, _titles: &[Id]) -> bool {
        false
    }
    /// For each of the person's notices: may they know of it right now? Not when its title is closed
    /// to them or gone, not when they lost the right it needs, not when that cannot be told. The one
    /// gate for the list, the count, the sockets and the way to the phone.
    fn may_see(&self, user: Id, rows: &[Notice]) -> Vec<bool>;
    /// What each of these is about; `None`: about no title.
    fn about(&self, _user: Id, rows: &[Notice]) -> Vec<Option<NoticeAbout>> {
        vec![None; rows.len()]
    }
    /// Users who manage issues (administrators and holders of the right).
    fn issue_managers(&self) -> Vec<Id> {
        Vec::new()
    }
    /// Users who manage requests (administrators and holders of the right).
    fn request_managers(&self) -> Vec<Id> {
        Vec::new()
    }
    /// The people besides its owner who asked for this too, for whom it is here now and who were not told yet.
    fn arrived_for(&self, _request: Id) -> Vec<Id> {
        Vec::new()
    }
    /// They were told.
    fn told_too(&self, _request: Id, _users: &[Id]) {}
    /// Who hears about a newer version.
    fn administrators(&self) -> Vec<Id> {
        Vec::new()
    }
    /// Users who have the series as a favourite or are watching it.
    fn series_followers(&self, _series: Id) -> Vec<Id> {
        Vec::new()
    }
    /// Users who follow the artist.
    fn artist_followers(&self, _artist: Id) -> Vec<Id> {
        Vec::new()
    }
    /// Who decides about music requests.
    fn music_managers(&self) -> Vec<Id> {
        Vec::new()
    }
    fn music_request(&self, _id: Id) -> Option<MusicBrief> {
        None
    }
    /// A title people want deleted, and the name of the first who asked.
    fn delete_ask(&self, _id: Id) -> Option<(DeleteAsk, String)> {
        None
    }
    /// The user exists and is not disabled (a disabled user's devices get no stream).
    fn active_user(&self, _user: Id) -> bool {
        true
    }
    /// The installation may still be used: its person is not disabled and the sign-in behind it is
    /// allowed by the person's device list. An error is no answer, neither yes nor no.
    fn device_allowed(&self, device: &NoticeDevice) -> Result<bool> {
        Ok(self.active_user(device.user_id))
    }
}

/// What an app says about itself when it registers.
#[derive(Debug, Clone, Default)]
pub struct NewDevice {
    pub platform: String,
    pub app: String,
    pub name: String,
    pub lang: Option<String>,
    /// The sign-in it belongs to; when that ends, the notices end with it.
    pub session: Option<Id>,
}

/// A person can send themselves a test notice this often ...
pub const TEST_EVERY: Duration = Duration::from_secs(10);
/// How often and how long new titles wait until they are read.
const UNREAD_WAIT: Duration = Duration::from_millis(500);
const UNREAD_WAITS: u32 = 600;
/// ... this many times in 24 hours ...
const TESTS_PER_DAY: usize = 5;
/// ... and to this many phones whose app is closed. The relay takes 300 messages a day from the whole
/// server, and one person's tests must not use up those of everybody.
const TEST_PHONES: usize = 4;
const DAY_MS: i64 = 86_400_000;

/// What an app gets next, see [`Notices::next_for`].
pub struct Batch {
    pub rows: Vec<Notice>,
    /// Everything up to here was looked at.
    pub upto: i64,
    pub more: bool,
}

pub struct NoticesConfig {
    pub repo: Arc<dyn NoticeRepo>,
    pub lookup: Arc<dyn Lookup>,
    pub facts: Arc<dyn NoticeFacts>,
    pub sink: Arc<dyn EventSink>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// New episodes are collected this long after the last one (or until the scan ends).
    pub quiet: Duration,
}

#[derive(Clone)]
pub struct Notices {
    c: Arc<NoticesConfig>,
    relay: Option<Relay>,
    /// When each person last sent themselves a test (Unix ms).
    tests: Arc<Mutex<HashMap<Id, i64>>>,
}

/// Most characters of a comment that go into a notice.
const TEXT_MAX: usize = 200;

fn short(s: &str) -> String {
    s.chars().take(TEXT_MAX).collect()
}

fn opt(s: &str) -> Value {
    if s.is_empty() { Value::Null } else { json!(s) }
}

impl Notices {
    pub fn new(c: NoticesConfig) -> Self {
        Notices {
            c: Arc::new(c),
            relay: None,
            tests: Arc::default(),
        }
    }

    /// Notices also go to phones whose app is closed.
    #[must_use]
    pub fn with_relay(mut self, relay: Relay) -> Self {
        self.relay = Some(relay);
        self
    }

    pub fn relay(&self) -> Option<&Relay> {
        self.relay.as_ref()
    }

    fn now(&self) -> i64 {
        (self.c.clock)()
    }

    // ---- writing ----

    /// Writes one notice unless the person switched that event's inbox off, and tells the
    /// sockets of that person.
    fn put(&self, n: NewNotice) -> Option<Notice> {
        let user = n.user_id;
        let pref = self
            .c
            .repo
            .prefs(user)
            .map(|p| effective_prefs(&p))
            .ok()?
            .into_iter()
            .find(|p| p.event == n.event)
            .filter(|p| p.inbox)?;
        self.write(&n, pref.alert)
    }

    fn write(&self, n: &NewNotice, alert: bool) -> Option<Notice> {
        let user = n.user_id;
        match self.c.repo.insert(n) {
            Ok(Some(row)) => {
                // Queued first: an open app may say "I have it" the moment it hears of the row.
                if let Some(relay) = self.relay.as_ref().filter(|_| alert) {
                    relay.queue(&row);
                }
                self.c.sink.emit(Event::NoticeAdded {
                    user,
                    notice: row.id,
                });
                Some(row)
            }
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(error = %e, "notice not written");
                None
            }
        }
    }

    fn base(&self, user: Id, event: NotifyEvent, args: Value) -> NewNotice {
        NewNotice {
            user_id: user,
            event,
            item_id: None,
            request_id: None,
            issue_id: None,
            args,
            created_at: self.now(),
        }
    }

    // ---- producers (blocking; the worker runs them off the async threads) ----

    /// A video request changed: tell its owner about approved, available, declined, failed, and who asked for the same that it
    /// is here.
    pub fn on_request(&self, id: Id) {
        let l = &self.c.lookup;
        let (Some(r), Some(x)) = (l.request(id), l.request_extra(id)) else {
            return;
        };
        // Whoever asked for the same hears it as well, for a show once their own seasons are here.
        let too = self.c.facts.arrived_for(id);
        for user in &too {
            let args = json!({"title": r.title, "year": r.year, "reason": null});
            let mut n = self.base(*user, NotifyEvent::RequestAvailable, args);
            n.request_id = Some(id);
            self.put(n);
        }
        if !too.is_empty() {
            self.c.facts.told_too(id, &too);
        }
        if r.state == RequestState::Pending {
            // A new request waits: every manager hears it once (the unique row per request and
            // person keeps a second change of the same request from adding another).
            let args = json!({"title": r.title, "year": r.year});
            for user in self.c.facts.request_managers() {
                if user == x.owner {
                    continue;
                }
                let mut n = self.base(user, NotifyEvent::RequestPending, args.clone());
                n.request_id = Some(id);
                self.put(n);
            }
            return;
        }
        let event = match r.state {
            // A request the owner's own rights approved at once: nothing to announce.
            RequestState::Approved if x.approved_by == Some(x.owner) => return,
            RequestState::Approved => NotifyEvent::RequestApproved,
            RequestState::Available => NotifyEvent::RequestAvailable,
            RequestState::Declined => NotifyEvent::RequestDeclined,
            RequestState::Failed if was_removed(x.error.as_deref()) => return,
            RequestState::Failed => NotifyEvent::RequestFailed,
            _ => return,
        };
        let mut args =
            json!({"title": r.title, "year": r.year, "reason": x.error.as_deref().map(short)});
        if let Some(day) = x.not_out.filter(|_| r.state == RequestState::Approved) {
            args["notOut"] = json!(day);
        }
        if r.state == RequestState::Failed {
            // Only somebody who manages requests can do something about it, and only they read why
            // (the words of Radarr or Sonarr, as in the list of requests).
            let managers = self.c.facts.request_managers();
            for user in managers.iter().filter(|u| **u != x.owner) {
                let mut n = self.base(*user, event, args.clone());
                n.request_id = Some(id);
                self.put(n);
            }
            if !managers.contains(&x.owner) {
                args["reason"] = Value::Null;
            }
        }
        let mut n = self.base(x.owner, event, args);
        n.request_id = Some(id);
        self.put(n);
    }

    /// A music request changed (its own area).
    pub fn on_music_request(&self, id: Id) {
        let Some(m) = self.c.facts.music_request(id) else {
            return;
        };
        if m.state == RequestState::Pending {
            // As with films: everybody who decides hears it once.
            let args = json!({"title": m.title, "artist": m.artist, "kind": m.kind});
            for user in self.c.facts.music_managers() {
                if user == m.owner {
                    continue;
                }
                let mut n = self.base(user, NotifyEvent::MusicRequestPending, args.clone());
                n.request_id = Some(id);
                self.put(n);
            }
            return;
        }
        let event = match m.state {
            RequestState::Approved if m.approved_by == Some(m.owner) => return,
            RequestState::Approved => NotifyEvent::MusicRequestApproved,
            RequestState::Available => NotifyEvent::MusicRequestAvailable,
            RequestState::Declined => NotifyEvent::MusicRequestDeclined,
            RequestState::Failed if was_removed(m.error.as_deref()) => return,
            RequestState::Failed => NotifyEvent::MusicRequestFailed,
            _ => return,
        };
        let mut args = json!({"title": m.title, "artist": m.artist, "kind": m.kind,
                              "reason": m.error.as_deref().map(short)});
        if m.state == RequestState::Failed {
            // As with films: who decides hears it too, and only they read why.
            let managers = self.c.facts.music_managers();
            for user in managers.iter().filter(|u| **u != m.owner) {
                let mut n = self.base(*user, event, args.clone());
                n.request_id = Some(id);
                self.put(n);
            }
            if !managers.contains(&m.owner) {
                args["reason"] = Value::Null;
            }
        }
        let mut n = self.base(m.owner, event, args);
        n.request_id = Some(id);
        self.put(n);
    }

    /// An issue was reported, commented on, resolved or reopened.
    pub fn on_issue(&self, issue: Id, change: IssueChange, comment: Option<Id>) {
        let Some(b) = self.c.lookup.issue(issue, change, comment) else {
            return;
        };
        let actor = b.actor_id;
        let args = json!({
            "title": b.title, "issueType": b.issue_type.as_str(), "season": b.season,
            "episode": b.episode, "actor": opt(&b.actor), "text": opt(&short(&b.text)),
        });
        let (event, audience): (NotifyEvent, Vec<Id>) = match change {
            IssueChange::Created => (NotifyEvent::IssueCreated, self.c.facts.issue_managers()),
            IssueChange::Comment if actor == Some(b.owner) => {
                (NotifyEvent::IssueComment, self.c.facts.issue_managers())
            }
            IssueChange::Comment => (NotifyEvent::IssueComment, vec![b.owner]),
            IssueChange::Resolved => (NotifyEvent::IssueResolved, vec![b.owner]),
            _ => return,
        };
        for user in audience {
            if Some(user) == actor {
                continue;
            }
            let mut n = self.base(user, event, args.clone());
            n.issue_id = Some(issue);
            self.put(n);
        }
    }

    /// Somebody asked for a title to be deleted, or it was decided. Its id stands in `request_id`, so each state is told once.
    pub fn on_delete_ask(&self, id: Id) {
        let Some((ask, actor)) = self.c.facts.delete_ask(id) else {
            return;
        };
        let args =
            |seasons: &[u32]| json!({"title": ask.title, "year": ask.year, "seasons": seasons});
        let event = match ask.state {
            DeleteAskState::Open => {
                let mut args = args(&ask.seasons());
                args["actor"] = opt(&actor);
                for user in self.c.facts.request_managers() {
                    if ask.asked_by(user).is_some() {
                        continue;
                    }
                    let mut n = self.base(user, NotifyEvent::DeleteRequestPending, args.clone());
                    n.request_id = Some(id);
                    self.put(n);
                }
                return;
            }
            DeleteAskState::Deleted => NotifyEvent::DeleteRequestDone,
            DeleteAskState::Declined => NotifyEvent::DeleteRequestDeclined,
            DeleteAskState::Withdrawn => return,
        };
        for p in &ask.people {
            if ask.decided_by == Some(p.user_id) {
                continue;
            }
            let mut args = args(&p.seasons);
            args["reason"] = json!(ask.answer.as_deref().map(short));
            let mut n = self.base(p.user_id, event, args);
            n.request_id = Some(id);
            self.put(n);
        }
    }

    /// New titles after a scan: for every series with new episodes, the people who follow it.
    pub fn on_added(&self, ids: &[Id]) {
        let l = &self.c.lookup;
        // (series, name, new episodes)
        let mut series: Vec<(Id, String, Vec<Id>)> = Vec::new();
        // (artist, name, new albums with their titles)
        type Album = (Id, String);
        let mut albums: Vec<(Id, String, Vec<Album>)> = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            if !seen.insert(*id) {
                continue;
            }
            let Some(it) = l.item(*id) else { continue };
            if it.kind == ItemKind::Album {
                let Some(artist) = it.parent else { continue };
                match albums.iter_mut().find(|a| a.0 == artist) {
                    Some(a) => a.2.push((*id, it.title)),
                    None => match l.item(artist) {
                        Some(b) if b.kind == ItemKind::Artist => {
                            albums.push((artist, b.title, vec![(*id, it.title)]));
                        }
                        _ => {}
                    },
                }
                continue;
            }
            if it.kind != ItemKind::Episode {
                continue;
            }
            // episode -> season -> series
            let mut cur = it.parent;
            let mut found = None;
            for _ in 0..3 {
                let Some(p) = cur else { break };
                let Some(b) = l.item(p) else { break };
                if b.kind == ItemKind::Series {
                    found = Some((p, b.title));
                    break;
                }
                cur = b.parent;
            }
            let Some((sid, name)) = found else { continue };
            match series.iter_mut().find(|s| s.0 == sid) {
                Some(s) => s.2.push(*id),
                None => series.push((sid, name, vec![*id])),
            }
        }
        for (sid, name, episodes) in series {
            for user in self.c.facts.series_followers(sid) {
                let ask: Vec<Id> = episodes.iter().copied().chain([sid]).collect();
                let open = self.c.facts.open_titles(user, &ask);
                let count = episodes.iter().filter(|e| open.contains(e)).count();
                if count == 0 || !open.contains(&sid) {
                    continue;
                }
                let mut n = self.base(
                    user,
                    NotifyEvent::NewEpisode,
                    json!({"title": name, "count": count}),
                );
                n.item_id = Some(sid);
                self.put(n);
            }
        }
        for (artist, name, new) in albums {
            for user in self.c.facts.artist_followers(artist) {
                let ask: Vec<Id> = new.iter().map(|a| a.0).chain([artist]).collect();
                let open = self.c.facts.open_titles(user, &ask);
                let mut theirs = new.iter().filter(|a| open.contains(&a.0));
                let Some((album, title)) = theirs.next().filter(|_| open.contains(&artist)) else {
                    continue;
                };
                // The album is named, so its id goes along: it decides later whether the row shows.
                let mut n = self.base(
                    user,
                    NotifyEvent::NewAlbum,
                    json!({"artist": name, "title": title, "albumId": album.to_string(),
                           "count": 1 + theirs.count()}),
                );
                n.item_id = Some(artist);
                self.put(n);
            }
        }
    }

    /// A newer engine version was found: the administrators hear it (the caller sends it once
    /// per version).
    pub fn on_update_available(&self, version: &str) {
        for user in self.c.facts.administrators() {
            let n = self.base(
                user,
                NotifyEvent::UpdateAvailable,
                json!({"version": version}),
            );
            self.put(n);
        }
    }

    /// A plugin has something to say: to this person, or to the administrators when it is about nobody.
    pub fn on_plugin(&self, plugin: &str, text: &str, user: Option<Id>, item: Option<Id>) {
        let people = user.map_or_else(|| self.c.facts.administrators(), |u| vec![u]);
        for user in people {
            let args = json!({"plugin": plugin, "text": text});
            let mut n = self.base(user, NotifyEvent::PluginMessage, args);
            n.item_id = item;
            self.write(&n, true);
        }
    }

    /// A service does not accept the person's link any more. The caller says it once per link.
    pub fn on_account_refused(&self, user: Id, service: &str) {
        let n = self.base(
            user,
            NotifyEvent::AccountRefused,
            json!({"service": service}),
        );
        self.write(&n, false);
    }

    // ---- the person's own view ----

    /// Leaves out what the person may not know of right now.
    fn shown(&self, user: Id, rows: Vec<Notice>) -> Vec<Notice> {
        if rows.is_empty() {
            return rows;
        }
        let may = self.c.facts.may_see(user, &rows);
        rows.into_iter()
            .zip(may)
            .filter_map(|(n, ok)| ok.then_some(n))
            .collect()
    }

    /// See [`NoticeFacts::about`].
    pub fn about(&self, user: Id, rows: &[Notice]) -> Vec<Option<NoticeAbout>> {
        self.c.facts.about(user, rows)
    }

    /// `after` given: what is newer than that id, oldest first (catching up). Else the newest
    /// first (the list). Hidden rows do not shorten a page.
    pub fn list(&self, user: Id, after: Option<i64>, limit: u32) -> Result<Vec<Notice>> {
        let limit = limit.clamp(1, 200);
        // Many hidden rows in front of a short page must not mean a query each.
        let read = limit.max(50);
        let mut at = after.unwrap_or(i64::MAX);
        let mut out = Vec::new();
        loop {
            let rows = match after {
                Some(_) => self.c.repo.list_after(user, at, read)?,
                None => self.c.repo.list_before(user, at, read)?,
            };
            let last = rows.last().map(|n| n.id);
            let full = rows.len() >= read as usize;
            out.extend(self.shown(user, rows));
            match last {
                Some(id) if full && out.len() < limit as usize => at = id,
                _ => break,
            }
        }
        out.truncate(limit as usize);
        Ok(out)
    }

    /// What an app gets whose cursor is at `after`: first what was hidden when the cursor passed it and
    /// is open by now (but nothing of `skip`), then up to `limit` newer ones. What is hidden among
    /// those is written down for this app, so its cursor may pass it.
    pub fn next_for(
        &self,
        device: Option<Id>,
        user: Id,
        after: i64,
        limit: u32,
        skip: &HashSet<i64>,
    ) -> Result<Batch> {
        let new = self.c.repo.list_after(user, after, limit)?;
        let (upto, more) = (
            new.last().map_or(after, |n| n.id),
            new.len() >= limit as usize,
        );
        let mut rows = match device {
            Some(d) => self.c.repo.withheld(d)?,
            None => Vec::new(),
        };
        rows.retain(|n| n.id <= after && !skip.contains(&n.id));
        rows.extend(new);
        let all: Vec<i64> = rows.iter().map(|n| n.id).collect();
        let rows = self.shown(user, rows);
        let open: HashSet<i64> = rows.iter().map(|n| n.id).collect();
        self.withhold(device, all, |id| id > after && !open.contains(&id))?;
        Ok(Batch { rows, upto, more })
    }

    /// An app says that its cursor is at `after`: what is hidden below was never shown to it.
    pub fn passed(&self, device: Id, user: Id, after: i64) -> Result<()> {
        let mut rows = self.c.repo.unread(user)?;
        rows.retain(|n| n.id <= after);
        let all: Vec<i64> = rows.iter().map(|n| n.id).collect();
        let open: HashSet<i64> = self.shown(user, rows).iter().map(|n| n.id).collect();
        self.withhold(Some(device), all, |id| !open.contains(&id))
    }

    fn withhold(&self, device: Option<Id>, ids: Vec<i64>, f: impl Fn(i64) -> bool) -> Result<()> {
        let hidden: Vec<i64> = ids.into_iter().filter(|id| f(*id)).collect();
        match device {
            Some(d) if !hidden.is_empty() => self.c.repo.withhold(d, &hidden),
            _ => Ok(()),
        }
    }

    /// May the person know of this one right now?
    pub fn shows(&self, user: Id, id: i64) -> bool {
        self.c
            .repo
            .list_after(user, id - 1, 1)
            .is_ok_and(|r| r.first().is_some_and(|n| n.id == id) && !self.shown(user, r).is_empty())
    }

    pub fn unread_count(&self, user: Id) -> Result<u32> {
        if self.c.repo.unread_count(user)? == 0 {
            return Ok(0);
        }
        let rows = self.shown(user, self.c.repo.unread(user)?);
        Ok(u32::try_from(rows.len()).unwrap_or(u32::MAX))
    }

    /// Marks the ids read; a foreign or unknown id is `NotFound` and nothing changes.
    pub fn read(&self, user: Id, ids: &[i64]) -> Result<()> {
        self.c.repo.mark_read(user, ids, self.now())
    }

    /// Marks everything the person can see read; what is hidden stays unread for the day it is back.
    pub fn read_all(&self, user: Id) -> Result<u32> {
        let all = self.c.repo.unread(user)?;
        let count = all.len();
        let ids: Vec<i64> = self.shown(user, all).iter().map(|n| n.id).collect();
        if ids.len() == count {
            return self.c.repo.mark_all_read(user, self.now());
        }
        self.c.repo.mark_read(user, &ids, self.now())?;
        Ok(u32::try_from(ids.len()).unwrap_or(u32::MAX))
    }

    /// Takes the ids out of the person's list for good; a foreign or unknown id is `NotFound` and nothing changes.
    pub fn remove(&self, user: Id, ids: &[i64]) -> Result<()> {
        self.c.repo.remove(user, ids, self.now())
    }

    /// Takes everything the person can see out of the list, up to the id `upto` (what came since stays).
    pub fn remove_all(&self, user: Id, upto: Option<i64>) -> Result<()> {
        let mut rows = self.c.repo.list_after(user, 0, u32::MAX)?;
        rows.retain(|n| upto.is_none_or(|u| n.id <= u));
        let ids: Vec<i64> = self.shown(user, rows).iter().map(|n| n.id).collect();
        self.c.repo.remove(user, &ids, self.now())
    }

    pub fn settings(&self, user: Id) -> Result<Vec<NoticePref>> {
        Ok(effective_prefs(&self.c.repo.prefs(user)?))
    }

    /// `changes` are `(event name, inbox, alert)`; an unknown event is a 400, a missing flag
    /// keeps what is set now.
    pub fn set_settings(
        &self,
        user: Id,
        changes: &[(String, Option<bool>, Option<bool>)],
    ) -> Result<Vec<NoticePref>> {
        let mut cur = effective_prefs(&self.c.repo.prefs(user)?);
        let mut out = Vec::new();
        for (name, inbox, alert) in changes {
            let Some(event) = NotifyEvent::parse_notice(name) else {
                return Err(EngineError::invalid("event", "unknown event"));
            };
            let Some(p) = cur.iter_mut().find(|p| p.event == event) else {
                continue;
            };
            if let Some(i) = inbox {
                p.inbox = *i;
            }
            if let Some(a) = alert {
                p.alert = *a;
            }
            out.push(*p);
        }
        self.c.repo.set_prefs(user, &out)?;
        self.settings(user)
    }

    /// A test notice to the person's own apps, the same way as every other. At most one in
    /// [`TEST_EVERY`] and a few a day.
    pub fn send_test(&self, user: Id) -> Result<Notice> {
        let now = self.now();
        let every = TEST_EVERY.as_millis() as i64;
        {
            let mut t = self.tests.lock().unwrap_or_else(|p| p.into_inner());
            // An entry from the future is from before the clock was set back.
            t.retain(|_, at| (0..every).contains(&(now - *at)));
            if let Some(at) = t.get(&user) {
                let left = (every - (now - at)) as u64;
                return Err(EngineError::Busy {
                    retry_after: Duration::from_secs(left.div_ceil(1000)),
                });
            }
            let sent = self
                .c
                .repo
                .times(user, NotifyEvent::Test, now - DAY_MS + 1, now)?;
            if let Some(at) = sent.len().checked_sub(TESTS_PER_DAY).map(|i| sent[i]) {
                let left = (at + DAY_MS - now) as u64;
                return Err(EngineError::Busy {
                    retry_after: Duration::from_secs(left.div_ceil(1000)),
                });
            }
            t.insert(user, now);
        }
        let row = self
            .write(&self.base(user, NotifyEvent::Test, json!({})), true)
            .ok_or_else(|| EngineError::Db("the test notice was not written".into()))?;
        let mut phones = self.c.repo.devices(user)?;
        phones.retain(|d| d.push.is_some());
        phones.sort_by_key(|d| std::cmp::Reverse((d.last_seen_at, d.created_at)));
        // Still in the time an open app has, so none of these is on its way yet.
        for d in phones.iter().skip(TEST_PHONES) {
            self.c.repo.drop_push(row.id, d.id)?;
        }
        Ok(row)
    }

    /// [`Notices::register_device`] with nothing but the names.
    pub fn add_device(
        &self,
        user: Id,
        platform: &str,
        app: &str,
        name: &str,
    ) -> Result<(NoticeDevice, String)> {
        self.register_device(
            user,
            &NewDevice {
                platform: platform.into(),
                app: app.into(),
                name: name.into(),
                ..NewDevice::default()
            },
        )
    }

    /// Registers a device and returns its row with the token, shown once.
    pub fn register_device(&self, user: Id, new: &NewDevice) -> Result<(NoticeDevice, String)> {
        let clean = |s: &str, field: &'static str, max: usize| {
            let s = s.trim();
            if s.is_empty() || s.chars().count() > max {
                Err(EngineError::invalid(field, "missing or too long"))
            } else {
                Ok(s.to_owned())
            }
        };
        let bytes: [u8; 32] = rand::random();
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let now = self.now();
        let d = NoticeDevice {
            id: Id::from_bytes(rand::random()),
            user_id: user,
            platform: clean(&new.platform, "platform", 32)?,
            app: clean(&new.app, "app", 64)?,
            name: clean(&new.name, "name", 100)?,
            token_hash: hash_token(&token),
            created_at: now,
            last_seen_at: now,
            lang: new.lang.as_deref().map(language).transpose()?,
            session_id: new.session,
            push: None,
            delivered_upto: 0,
            delivered_at: None,
        };
        self.c.repo.add_device(&d)?;
        Ok((d, token))
    }

    pub fn set_device_lang(&self, user: Id, id: Id, lang: &str) -> Result<()> {
        self.c
            .repo
            .set_device_lang(user, id, Some(&language(lang)?))
    }

    /// The relay handle of a phone and its public key, or `None` to stop pushes to it.
    pub fn set_device_push(&self, user: Id, id: Id, push: Option<(&str, &str)>) -> Result<()> {
        let push = match push {
            None => None,
            Some((handle, key)) => {
                // The relay's text, passed back as it came; with the largest envelope it has to fit
                // into the 2 KB of a request.
                let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
                if handle.is_empty() || handle.len() > 400 || !handle.bytes().all(plain) {
                    return Err(EngineError::invalid("apns.device", "not a relay handle"));
                }
                if envelope::device_key(key).is_none() {
                    return Err(EngineError::invalid("apns.pub", "not an X25519 public key"));
                }
                Some(DevicePush {
                    handle: handle.to_owned(),
                    key: key.to_owned(),
                    set_at: self.now(),
                })
            }
        };
        self.c.repo.set_device_push(user, id, push.as_ref())
    }

    /// The app has this notice, so the relay need not bring it. `NotFound` for a notice that is not
    /// the person's.
    pub fn ack(&self, device: Id, id: i64) -> Result<()> {
        if self.c.repo.ack_device(device, id, self.now())? {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }

    /// The app has exactly these.
    pub fn ack_read(&self, device: Id, ids: &[i64]) -> Result<()> {
        self.c.repo.ack_read(device, ids, self.now())
    }

    /// The installation that registered with this sign-in.
    pub fn device_for_session(&self, session: Id) -> Result<Option<NoticeDevice>> {
        self.c.repo.device_by_session(session)
    }

    pub fn devices(&self, user: Id) -> Result<Vec<NoticeDevice>> {
        self.c.repo.devices(user)
    }

    pub fn delete_device(&self, user: Id, id: Id) -> Result<()> {
        self.c.repo.delete_device(user, id)
    }

    /// The device a token belongs to; its last-seen time moves on.
    pub fn device_for_token(&self, token: &str) -> Result<Option<NoticeDevice>> {
        let Some(d) = self.c.repo.device_by_token(&hash_token(token))? else {
            return Ok(None);
        };
        if !self.c.facts.device_allowed(&d)? {
            return Ok(None);
        }
        let _ = self.c.repo.touch_device(d.id, self.now());
        Ok(Some(d))
    }

    /// The user exists and is not disabled.
    pub fn user_active(&self, user: Id) -> bool {
        self.c.facts.active_user(user)
    }

    /// The device is still registered and allowed; the stream ends when this turns false. A database
    /// that does not answer is no reason to end it, and none to send.
    pub fn device_alive(&self, d: &NoticeDevice) -> Result<bool> {
        Ok(self.c.facts.device_allowed(d)?
            && self.c.repo.devices(d.user_id)?.iter().any(|x| x.id == d.id))
    }

    /// Deletes notices older than 90 days; returns how many.
    pub fn prune(&self) -> Result<u32> {
        self.c.repo.prune_before(self.now() - NOTICE_KEEP_MS)
    }

    // ---- the background task ----

    /// Listens to the hub and writes the notices. Call once, inside the runtime.
    pub fn spawn(&self, mut hub: broadcast::Receiver<Event>) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::spawn(async move {
            let mut batch: Vec<Id> = Vec::new();
            let mut deadline: Option<Instant> = None;
            let mut waited = 0;
            loop {
                let wait = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    ev = hub.recv() => match ev {
                        Ok(Event::LibraryChanged { added, .. }) if !added.is_empty() => {
                            batch.extend(added);
                            deadline = Some(Instant::now() + me.c.quiet);
                        }
                        Ok(Event::ScanProgress { state: ScanState::Done { .. }, .. }) => {
                            if !batch.is_empty() {
                                deadline = Some(Instant::now());
                            }
                        }
                        Ok(Event::RequestChanged { request }) => me.run(Job::Request(request)),
                        Ok(Event::MusicRequestChanged { request }) => me.run(Job::Music(request)),
                        Ok(Event::DeleteAskChanged { ask }) => me.run(Job::DeleteAsk(ask)),
                        Ok(Event::IssueChanged { issue, change, comment }) => {
                            me.run(Job::Issue(issue, change, comment));
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    () = wait => {
                        if waited < UNREAD_WAITS && me.unread(&batch).await {
                            waited += 1;
                            deadline = Some(Instant::now() + UNREAD_WAIT);
                            continue;
                        }
                        waited = 0;
                        deadline = None;
                        me.run(Job::Added(std::mem::take(&mut batch)));
                    }
                }
            }
            if !batch.is_empty() {
                me.run(Job::Added(batch));
            }
        })
    }

    async fn unread(&self, titles: &[Id]) -> bool {
        let (me, titles) = (self.clone(), titles.to_vec());
        tokio::task::spawn_blocking(move || me.c.facts.unread(&titles))
            .await
            .unwrap_or(false)
    }

    fn run(&self, job: Job) {
        let me = self.clone();
        tokio::task::spawn_blocking(move || match job {
            Job::Request(id) => me.on_request(id),
            Job::Music(id) => me.on_music_request(id),
            Job::DeleteAsk(id) => me.on_delete_ask(id),
            Job::Issue(i, c, k) => me.on_issue(i, c, k),
            Job::Added(ids) => me.on_added(&ids),
        });
    }
}

enum Job {
    Request(Id),
    Music(Id),
    DeleteAsk(Id),
    Issue(Id, IssueChange, Option<Id>),
    Added(Vec<Id>),
}

/// A language tag as an app sends it (`de`, `en-GB`).
fn language(tag: &str) -> Result<String> {
    let t = tag.trim();
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    if t.is_empty() || t.len() > 35 || !t.bytes().all(plain) {
        return Err(EngineError::invalid(
            "lang",
            "use a language tag such as de or en-GB",
        ));
    }
    Ok(t.to_owned())
}

/// The stored form of a device token.
pub fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}
