//! The background worker: listens to the live hub, turns events into messages (new titles are
//! batched per scan and series), and delivers each message to every target that asked for it,
//! with retry and backoff. Nothing here runs on a request path.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::issues::{IssueChange, IssueType};
use engine_domain::requests::RequestState;
use engine_domain::{Event, Id, ItemKind, NotifyEvent, NotifyTarget, ScanState};
use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::message::{AddedWhat, Msg, Notice, PlayExtra};
use crate::send::{self, Job, Outcome};
use crate::service::{Inner, Listener, Notify};

pub(crate) enum Input {
    Notice(Notice),
}

/// Timing of the worker; tests use small values.
#[derive(Debug, Clone)]
pub struct Schedule {
    /// Waits between the attempts of one delivery (so `len() + 1` attempts).
    pub backoff: Vec<Duration>,
    /// New titles are sent after this long without another one (or when the scan ends).
    pub quiet: Duration,
    /// Deliveries waiting or running over all targets (hard ceiling); more are dropped with a
    /// warning.
    pub max_pending: usize,
    /// Deliveries waiting or running for one target; a dead target fills only its own share.
    pub max_pending_per_target: usize,
    /// Failed sign-ins are collected for this long and sent as one message.
    pub signin_window: Duration,
    /// Requests in flight at the same time.
    pub concurrency: usize,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            backoff: vec![
                Duration::from_secs(5),
                Duration::from_secs(30),
                Duration::from_secs(120),
                Duration::from_secs(600),
            ],
            quiet: Duration::from_secs(20),
            max_pending: 200,
            max_pending_per_target: 50,
            signin_window: Duration::from_secs(60),
            concurrency: 8,
        }
    }
}

/// The few facts of an item the messages need.
#[derive(Debug, Clone)]
pub struct ItemBrief {
    pub kind: ItemKind,
    pub title: String,
    pub year: Option<i32>,
    pub parent: Option<Id>,
}

#[derive(Debug, Clone)]
pub struct RequestBrief {
    pub state: RequestState,
    pub title: String,
    pub year: Option<i32>,
    pub user: String,
    pub updated_at: i64,
}

/// What else a request message needs: whose it is and who approved it.
#[derive(Debug, Clone)]
pub struct RequestExtra {
    pub owner: Id,
    pub approved_by: Option<Id>,
    /// The decline reason or send error, for managers' messages.
    pub error: Option<String>,
    /// The watchlist made this request (an auto-request, Seerr `MEDIA_AUTO_REQUESTED`).
    pub from_watchlist: bool,
    /// It is not out yet; the day (`yyyy-mm-dd`), empty while nobody knows it.
    pub not_out: Option<String>,
}

/// The facts of an issue event.
#[derive(Debug, Clone)]
pub struct IssueBrief {
    pub title: String,
    pub issue_type: IssueType,
    pub season: u32,
    pub episode: u32,
    /// The reporter.
    pub owner: Id,
    /// Who did it, as an id (`None` when unknown).
    pub actor_id: Option<Id>,
    /// Who did it (the comment's author, who resolved it, the reporter).
    pub actor: String,
    /// The comment text, if the event has one.
    pub text: String,
}

/// Reads facts from the database (blocking calls; the worker runs them off the async threads).
pub trait Lookup: Send + Sync {
    fn item(&self, id: Id) -> Option<ItemBrief>;
    fn request(&self, id: Id) -> Option<RequestBrief>;
    /// Owner and approver of a request; without it the message has no per-user audience.
    fn request_extra(&self, _id: Id) -> Option<RequestExtra> {
        None
    }
    fn issue(&self, _issue: Id, _change: IssueChange, _comment: Option<Id>) -> Option<IssueBrief> {
        None
    }
    /// The item's provider ids under Jellyfin's keys (`Tmdb`, `Imdb`, …).
    fn provider_ids(&self, _item: Id) -> Vec<(&'static str, String)> {
        Vec::new()
    }
    /// May the user manage requests (`issues` = false) or issues (`issues` = true)?
    fn manages(&self, _user: Id, _issues: bool) -> bool {
        false
    }
    /// The name an administrator gave the server; `None`: the one of the configuration.
    fn server_name(&self) -> Option<String> {
        None
    }
}

/// Jellyfin's `BaseItemKind` name of an item kind.
pub(crate) fn jellyfin_type(k: ItemKind) -> &'static str {
    match k {
        ItemKind::Movie => "Movie",
        ItemKind::Series => "Series",
        ItemKind::Season => "Season",
        ItemKind::Episode => "Episode",
        ItemKind::Collection => "BoxSet",
        ItemKind::Artist => "MusicArtist",
        ItemKind::Album => "MusicAlbum",
        ItemKind::Track => "Audio",
        ItemKind::Photo => "Photo",
        ItemKind::PhotoAlbum => "PhotoAlbum",
        ItemKind::Book => "Book",
        ItemKind::AudioBook => "AudioBook",
        ItemKind::Folder => "Folder",
        _ => "Video",
    }
}

/// Most messages one batch of new titles may make; the rest is summed up in one line.
/// How long the new titles of one scan wait for a listener that is behind, and how often they look.
const LISTENER_WAIT: std::time::Duration = std::time::Duration::from_secs(1800);
const LISTENER_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);
const MAX_GROUPS: usize = 10;

/// One message per series (episodes), per movie or album while there are few, and summaries
/// for the rest. Seasons, series rows, artists and collections are not announced themselves.
pub fn group_added(ids: &[Id], lookup: &dyn Lookup, at: i64) -> Vec<Notice> {
    grouped(ids, lookup, at, true)
}

/// `sum`: many titles become one line, as people read it. Without it every film, series and album
/// is there, as a program needs it.
fn grouped(ids: &[Id], lookup: &dyn Lookup, at: i64, sum: bool) -> Vec<Notice> {
    struct Series {
        id: Id,
        name: String,
        count: u32,
    }
    let mut series: Vec<Series> = Vec::new();
    let mut movies: Vec<(Id, String, Option<i32>)> = Vec::new();
    let mut albums: Vec<(Id, String)> = Vec::new();
    let (mut tracks, mut other) = (0u32, 0u32);
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(*id) {
            continue;
        }
        let Some(it) = lookup.item(*id) else { continue };
        match it.kind {
            ItemKind::Episode => {
                // Up to Series: episode -> season -> series.
                let mut cur = it.parent;
                let mut found = None;
                for _ in 0..3 {
                    let Some(p) = cur else { break };
                    let Some(b) = lookup.item(p) else { break };
                    if b.kind == ItemKind::Series {
                        found = Some((p, b.title));
                        break;
                    }
                    cur = b.parent;
                }
                let (sid, name) = found.unwrap_or((*id, it.title));
                match series.iter_mut().find(|s| s.id == sid) {
                    Some(s) => s.count += 1,
                    None => series.push(Series {
                        id: sid,
                        name,
                        count: 1,
                    }),
                }
            }
            ItemKind::Movie => movies.push((*id, it.title, it.year)),
            ItemKind::Album => albums.push((*id, it.title)),
            ItemKind::Track => tracks += 1,
            ItemKind::Series | ItemKind::Season | ItemKind::Artist | ItemKind::Collection => {}
            _ => other += 1,
        }
    }
    let mut out: Vec<Msg> = Vec::new();
    for s in series {
        out.push(Msg::Added {
            name: s.name,
            what: AddedWhat::Episodes,
            count: s.count,
            item: Some(s.id),
            year: None,
        });
    }
    if movies.len() <= 3 || !sum {
        for (id, name, year) in movies {
            out.push(Msg::Added {
                name,
                what: AddedWhat::Movies,
                count: 1,
                item: Some(id),
                year,
            });
        }
    } else {
        out.push(Msg::Added {
            name: String::new(),
            what: AddedWhat::Movies,
            count: u32::try_from(movies.len()).unwrap_or(u32::MAX),
            item: None,
            year: None,
        });
    }
    for (id, name) in albums {
        out.push(Msg::Added {
            name,
            what: AddedWhat::Albums,
            count: 1,
            item: Some(id),
            year: None,
        });
    }
    if tracks > 0 {
        out.push(Msg::Added {
            name: String::new(),
            what: AddedWhat::Tracks,
            count: tracks,
            item: None,
            year: None,
        });
    }
    if other > 0 {
        out.push(Msg::Added {
            name: String::new(),
            what: AddedWhat::Other,
            count: other,
            item: None,
            year: None,
        });
    }
    if sum && out.len() > MAX_GROUPS {
        let rest: u32 = out
            .split_off(MAX_GROUPS - 1)
            .iter()
            .map(|m| match m {
                Msg::Added { count, .. } => *count,
                _ => 0,
            })
            .sum();
        out.push(Msg::Added {
            name: String::new(),
            what: AddedWhat::Other,
            count: rest,
            item: None,
            year: None,
        });
    }
    out.into_iter().map(|m| Notice::new(at, m)).collect()
}

/// An activity line as a message, for the kinds a target can ask for.
fn from_activity(
    kind: &str,
    text: &str,
    overview: Option<&str>,
    item: Option<Id>,
    user_id: Option<Id>,
    play: Option<engine_domain::PlayFacts>,
) -> Option<Msg> {
    match kind {
        "VideoPlayback" | "AudioPlayback" | "VideoPlaybackStopped" | "AudioPlaybackStopped" => {
            let start = !kind.ends_with("Stopped");
            let verb = if start {
                " is playing "
            } else {
                " stopped playing "
            };
            let (user, title) = text.split_once(verb)?;
            Some(Msg::Playback {
                start,
                user: user.to_owned(),
                title: title.to_owned(),
                device: overview.unwrap_or_default().to_owned(),
                item,
                facts: Box::new(PlayExtra {
                    user_id,
                    play,
                    ..PlayExtra::default()
                }),
            })
        }
        "AuthenticationFailed" => Some(Msg::SignInFailed {
            line: text.to_owned(),
            detail: overview.map(str::to_owned),
        }),
        _ => None,
    }
}

impl Notify {
    /// Starts the worker on the current runtime. Call once; a second call returns `None`.
    pub fn spawn(
        &self,
        mut hub: broadcast::Receiver<Event>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let mut inbox = self
            .inner
            .rx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()?;
        let me = self.clone();
        Some(tokio::spawn(async move {
            let states: Arc<Mutex<HashMap<Id, RequestState>>> = Arc::default();
            let mut batch: Vec<Id> = Vec::new();
            let mut deadline: Option<Instant> = None;
            // Failed sign-ins of the open window: the first one, the count, the latest line.
            let mut fails: Option<(u32, Msg)> = None;
            let mut fail_deadline: Option<Instant> = None;
            loop {
                let wait = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending().await,
                    }
                };
                let fail_wait = async {
                    match fail_deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    ev = hub.recv() => match ev {
                        Ok(Event::LibraryChanged { added, .. }) => {
                            if !added.is_empty() {
                                batch.extend(added);
                                deadline = Some(Instant::now() + me.inner.schedule.quiet);
                            }
                        }
                        Ok(Event::ScanProgress { state: ScanState::Done { .. }, .. }) => {
                            if !batch.is_empty() {
                                me.flush(std::mem::take(&mut batch));
                                deadline = None;
                            }
                        }
                        Ok(Event::ActivityLog { kind, text, overview, item, user, play, .. }) => {
                            match from_activity(&kind, &text, overview.as_deref(), item, user, play) {
                                Some(msg @ Msg::SignInFailed { .. }) => {
                                    // An unauthenticated caller can make these at will: one
                                    // message per window, with the count.
                                    fails = match fails.take() {
                                        Some((n, _)) => Some((n.saturating_add(1), msg)),
                                        None => {
                                            fail_deadline =
                                                Some(Instant::now() + me.inner.schedule.signin_window);
                                            Some((1, msg))
                                        }
                                    };
                                }
                                Some(msg @ Msg::Playback { .. }) => me.play_later(msg),
                                Some(msg) => me.send_later(Notice::new(me.now(), msg)),
                                None => {}
                            }
                        }
                        Ok(Event::RequestChanged { request }) => {
                            me.request_changed(request, Arc::clone(&states));
                        }
                        Ok(Event::IssueChanged { issue, change, comment }) => {
                            me.issue_changed(issue, change, comment);
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    inp = inbox.recv() => match inp {
                        Some(Input::Notice(n)) => me.send_later(n),
                        None => break,
                    },
                    () = wait => {
                        me.flush(std::mem::take(&mut batch));
                        deadline = None;
                    }
                    () = fail_wait => {
                        fail_deadline = None;
                        me.send_fails(fails.take());
                    }
                }
            }
            if !batch.is_empty() {
                me.flush(batch);
            }
            me.send_fails(fails.take());
        }))
    }

    /// The failed sign-ins of one window as one message (the plain line when it was just one).
    fn send_fails(&self, fails: Option<(u32, Msg)>) {
        let Some((count, last)) = fails else { return };
        let msg = match last {
            Msg::SignInFailed { line, .. } if count > 1 => Msg::SignInsFailed { count, last: line },
            other => other,
        };
        self.send_later(Notice::new(self.now(), msg));
    }

    fn send_later(&self, n: Notice) {
        let me = self.clone();
        tokio::spawn(async move { me.dispatch(n).await });
    }

    /// A play message with the item's type and provider ids from the store.
    fn play_later(&self, msg: Msg) {
        let me = self.clone();
        tokio::spawn(async move {
            let at = me.now();
            let lookup = Arc::clone(&me.inner.lookup);
            let msg = tokio::task::spawn_blocking(move || {
                let mut msg = msg;
                if let Msg::Playback {
                    item: Some(item),
                    facts,
                    ..
                } = &mut msg
                {
                    facts.item_type = lookup.item(*item).map(|b| jellyfin_type(b.kind));
                    facts.provider_ids = lookup.provider_ids(*item);
                }
                msg
            })
            .await;
            if let Ok(msg) = msg {
                me.dispatch(Notice::new(at, msg)).await;
            }
        });
    }

    fn flush(&self, ids: Vec<Id>) {
        if ids.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let lookup = Arc::clone(&me.inner.lookup);
            let at = me.now();
            let listens = me.listens(NotifyEvent::ItemAdded).is_some();
            let (each, notices) = tokio::task::spawn_blocking(move || {
                let each = if listens {
                    grouped(&ids, lookup.as_ref(), at, false)
                } else {
                    Vec::new()
                };
                (each, group_added(&ids, lookup.as_ref(), at))
            })
            .await
            .unwrap_or_default();
            for n in notices {
                me.send(n).await;
            }
            let until = tokio::time::Instant::now() + LISTENER_WAIT;
            for n in each {
                while tokio::time::Instant::now() < until
                    && me
                        .listens(NotifyEvent::ItemAdded)
                        .is_some_and(|l| !l.room(NotifyEvent::ItemAdded))
                {
                    tokio::time::sleep(LISTENER_PAUSE).await;
                }
                me.tell(&n);
            }
        });
    }

    /// Sends a message when a request entered a state people hear about. A request not seen
    /// before counts only when it changed in the last minute (so a restart does not repeat old
    /// news).
    fn request_changed(&self, id: Id, states: Arc<Mutex<HashMap<Id, RequestState>>>) {
        let me = self.clone();
        tokio::spawn(async move {
            let lookup = Arc::clone(&me.inner.lookup);
            let Ok(Some((r, extra))) = tokio::task::spawn_blocking(move || {
                lookup.request(id).map(|r| (r, lookup.request_extra(id)))
            })
            .await
            else {
                return;
            };
            let now = me.now();
            let prev = states
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(id, r.state);
            let fresh = prev.is_none() && now - r.updated_at < 60_000;
            if prev == Some(r.state) || (prev.is_none() && !fresh) {
                return;
            }
            // A request the user's own rights approved at once (the approver is the requester).
            let auto = extra
                .as_ref()
                .is_some_and(|e| e.approved_by == Some(e.owner) && prev.is_none());
            let from_watchlist = extra.as_ref().is_some_and(|e| e.from_watchlist) && prev.is_none();
            let event = match r.state {
                RequestState::Pending | RequestState::Approved if from_watchlist => {
                    NotifyEvent::RequestAutoRequested
                }
                RequestState::Pending => NotifyEvent::RequestPending,
                RequestState::Approved if auto => NotifyEvent::RequestAutoApproved,
                RequestState::Approved => NotifyEvent::RequestApproved,
                RequestState::Available => NotifyEvent::RequestAvailable,
                RequestState::Declined => NotifyEvent::RequestDeclined,
                RequestState::Failed => NotifyEvent::RequestFailed,
                _ => return,
            };
            let msg = match extra {
                Some(e) => Msg::RequestEvent {
                    event,
                    title: r.title,
                    year: r.year,
                    user: r.user,
                    reason: e.error,
                    owner: Some(e.owner),
                },
                // A lookup without owners (older wiring, tests): the two classic messages only.
                None => match event {
                    NotifyEvent::RequestApproved | NotifyEvent::RequestAvailable => Msg::Request {
                        available: event == NotifyEvent::RequestAvailable,
                        title: r.title,
                        year: r.year,
                        user: r.user,
                    },
                    _ => return,
                },
            };
            me.dispatch(Notice::new(now, msg)).await;
        });
    }

    fn issue_changed(&self, issue: Id, change: IssueChange, comment: Option<Id>) {
        let me = self.clone();
        tokio::spawn(async move {
            let lookup = Arc::clone(&me.inner.lookup);
            let Ok(Some(b)) =
                tokio::task::spawn_blocking(move || lookup.issue(issue, change, comment)).await
            else {
                return;
            };
            me.dispatch(Notice::new(
                me.now(),
                Msg::Issue {
                    change,
                    title: b.title,
                    issue_type: b.issue_type,
                    season: b.season,
                    episode: b.episode,
                    actor: b.actor,
                    text: b.text,
                    owner: Some(b.owner),
                },
            ))
            .await;
        });
    }

    /// Does this target hear this message? A server target hears what it asked for; a user's own
    /// target only what concerns that user: their own requests and issues, and for those who
    /// manage requests or issues the events aimed at managers.
    async fn wanted(&self, t: &NotifyTarget, n: &Notice, ev: NotifyEvent) -> bool {
        if !t.enabled || !t.events.contains(&ev) {
            return false;
        }
        let Some(user) = t.user_id else { return true };
        if !ev.for_users() {
            return false;
        }
        let is_issue = matches!(
            ev,
            NotifyEvent::IssueCreated
                | NotifyEvent::IssueComment
                | NotifyEvent::IssueResolved
                | NotifyEvent::IssueReopened
        );
        if !ev.for_managers() && n.subject() == Some(user) {
            return true;
        }
        // Managers hear what is aimed at managers, and every comment, resolve and reopen of issues.
        if ev.for_managers() || is_issue {
            let lookup = Arc::clone(&self.inner.lookup);
            return tokio::task::spawn_blocking(move || lookup.manages(user, is_issue))
                .await
                .unwrap_or(false);
        }
        false
    }

    /// Tells the listener, finds the targets that want this message and starts one delivery each.
    pub(crate) async fn dispatch(&self, n: Notice) {
        self.tell(&n);
        self.send(n).await;
    }

    fn listens(&self, ev: NotifyEvent) -> Option<&Arc<dyn Listener>> {
        self.inner.listener.get().filter(|l| l.wants(ev))
    }

    /// Hands it to the listener inside the server.
    fn tell(&self, n: &Notice) {
        let Some(ev) = n.event() else { return };
        if let Some(l) = self.listens(ev) {
            let body = crate::render_webhook(n, "en", &self.inner.facts(), None);
            l.hear(ev, n.person(), n.item(), body);
        }
    }

    async fn send(&self, n: Notice) {
        let Some(ev) = n.event() else { return };
        let repo = Arc::clone(&self.inner.repo);
        let targets = match tokio::task::spawn_blocking(move || repo.list()).await {
            Ok(Ok(t)) => t,
            _ => return,
        };
        let mut wanted = Vec::new();
        for t in targets {
            if self.wanted(&t, &n, ev).await {
                wanted.push(t);
            }
        }
        for t in wanted {
            if self.inner.pending.load(Ordering::Relaxed) >= self.inner.schedule.max_pending {
                tracing::warn!("notification queue is full; a message was dropped");
                continue;
            }
            {
                let mut by = self
                    .inner
                    .pending_by_target
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let n = by.entry(t.id).or_insert(0);
                if *n >= self.inner.schedule.max_pending_per_target {
                    tracing::warn!("a notification target is not answering; a message was dropped");
                    continue;
                }
                *n += 1;
            }
            self.inner.pending.fetch_add(1, Ordering::Relaxed);
            let me = self.clone();
            let n = n.clone();
            tokio::spawn(async move {
                let done = me.deliver_with_retry(&t, &n).await;
                // Free the slot before the bookkeeping: once a result is recorded, the target
                // takes new messages again.
                me.inner.pending.fetch_sub(1, Ordering::Relaxed);
                {
                    let mut by = me
                        .inner
                        .pending_by_target
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if let Some(c) = by.get_mut(&t.id) {
                        *c -= 1;
                        if *c == 0 {
                            by.remove(&t.id);
                        }
                    }
                }
                if let Some((ok, message)) = done {
                    me.record(t.id, ok, message).await;
                }
            });
        }
    }

    async fn record(&self, id: Id, ok: bool, message: String) {
        let repo = Arc::clone(&self.inner.repo);
        let at = self.now();
        let _ = tokio::task::spawn_blocking(move || repo.record_result(id, at, ok, &message)).await;
    }

    /// Delivers one message to one target; the outcome is recorded by the caller.
    /// `None`: the target was removed or switched off while the message waited.
    async fn deliver_with_retry(&self, t: &NotifyTarget, n: &Notice) -> Option<(bool, String)> {
        let inner: &Inner = &self.inner;
        let mut t = t.clone();
        let attempts = inner.schedule.backoff.len() + 1;
        let mut last = String::new();
        for i in 0..attempts {
            // Somebody may have corrected the target since the last attempt.
            if i > 0 {
                let (repo, id) = (Arc::clone(&inner.repo), t.id);
                let now = tokio::task::spawn_blocking(move || repo.get(id)).await;
                match now {
                    Ok(Ok(Some(new))) if new.enabled => t = new,
                    Ok(Ok(_)) => return None,
                    // The store does not answer: the target as it was.
                    _ => {}
                }
            }
            let Some(url) = inner.seal.open(&t.url_sealed, t.id.as_bytes()) else {
                return Some((false, "the saved address cannot be read".into()));
            };
            let out = {
                let _p = inner.permits.acquire().await;
                send::deliver(
                    &inner.client,
                    Job {
                        kind: t.kind,
                        url: &url,
                        notice: n,
                        lang: &t.language,
                        server: &inner.facts(),
                        poster_base: t.poster_base.as_deref(),
                    },
                )
                .await
            };
            match out {
                Outcome::Delivered(s) => return Some((true, format!("delivered ({s})"))),
                Outcome::Fail(m) => return Some((false, m)),
                Outcome::Retry { message, after } => {
                    last = message;
                    if let Some(b) = inner.schedule.backoff.get(i) {
                        tokio::time::sleep(after.unwrap_or(*b)).await;
                    }
                }
            }
        }
        Some((false, format!("gave up after {attempts} attempts: {last}")))
    }
}
