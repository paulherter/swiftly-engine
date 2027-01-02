//! SyncPlay (watch together), Jellyfin-compatible. The group is ONE state machine: [`State`]
//! is `Idle | Waiting | Paused | Playing`, every request goes through [`Group::handle`], and
//! every answer is a list of [`Out`] messages (`SyncPlayCommand` / `SyncPlayGroupUpdate`) for
//! devices. No I/O and no clock in here: the caller passes `now` (Unix ms) and an [`Env`] for the
//! two facts that live in the library (run time of an item, may this user play it). The rules
//! (who waits for whom, when a seek is "ready", the delays) follow how Jellyfin's group states
//! behave, written down again here.
//!
//! Deliberate differences from Jellyfin:
//! - After an Unpause that forces a waiting group to play, buffering reports are ignored for
//!   [`IGNORE_BUFFERING_MS`] (Jellyfin keeps a flag until the state ends).
//! - Who loses the connection keeps the seat for [`AWAY_MS`] and holds nobody back meanwhile
//!   ([`Group::connection_lost`]). Who comes back is brought to where the group is; the others
//!   neither stop nor hear of it ([`Group::rejoin`]).
//! - Who sets a title that somebody in the group may not play is told so (`LibraryAccessDenied`).
//! - The same title set by two members at once (both reach the end of an episode) counts once.

use engine_domain::Id;
use serde_json::{Value, json};
use swiftly_proto::time::format_unix_ms;

pub const DEFAULT_PING_MS: i64 = 500;
pub const TIME_SYNC_OFFSET_MS: i64 = 2000;
pub const MAX_PLAYBACK_OFFSET_MS: i64 = 500;
pub const MAX_CATCH_UP_OFFSET_MS: i64 = 5000;
/// A group waits for a silent client this long, then goes on without it.
pub const WAIT_TIMEOUT_MS: i64 = 30_000;
pub const IGNORE_BUFFERING_MS: i64 = 2000;
/// Who lost the connection keeps the seat this long. Swiftly Player waits 60 s for its socket and
/// then tries to join three times, 7 s each.
pub const AWAY_MS: i64 = 90_000;
/// The longest one-way time that counts: one member with a broken report must not delay every
/// start by minutes.
pub const MAX_PING_MS: i64 = 2000;
/// The same title set again by another member within this time is the same wish.
pub const SAME_PLAY_MS: i64 = 5000;
/// Most queue entries one group holds (a client bug must not grow memory).
pub const MAX_QUEUE: usize = 2000;
const TICKS_PER_MS: i64 = 10_000;

/// The facts the group needs from the library.
pub trait Env {
    /// Run time of the item in ticks; `None` = unknown item.
    fn run_time_ticks(&self, item: Id) -> Option<i64>;
    /// May this user play the item?
    fn may_play(&self, user: Id, item: Id) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Idle,
    Waiting,
    Paused,
    Playing,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Idle => "Idle",
            Kind::Waiting => "Waiting",
            Kind::Paused => "Paused",
            Kind::Playing => "Playing",
        }
    }
}

/// What a waiting group remembers: where it came from and what it does once all are ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    /// Play when everybody is ready (else pause).
    pub resume: bool,
    /// The state the group was in when the wait began.
    pub initial: Option<Kind>,
    /// The position changed, so a client has to show it has applied it.
    pub jumped: bool,
    pub since: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Waiting(Wait),
    Paused,
    /// `ignore_until`: buffering reports before this time are ignored (Unix ms).
    Playing {
        ignore_until: i64,
    },
}

impl State {
    pub fn kind(&self) -> Kind {
        match self {
            State::Idle => Kind::Idle,
            State::Waiting(_) => Kind::Waiting,
            State::Paused => Kind::Paused,
            State::Playing { .. } => Kind::Playing,
        }
    }

    fn waiting(now: i64) -> State {
        State::Waiting(Wait {
            resume: false,
            initial: None,
            jumped: false,
            since: now,
        })
    }

    fn playing() -> State {
        State::Playing { ignore_until: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    One,
    All,
    None,
}

impl Repeat {
    pub fn name(self) -> &'static str {
        match self {
            Repeat::One => "RepeatOne",
            Repeat::All => "RepeatAll",
            Repeat::None => "RepeatNone",
        }
    }

    pub fn from_name(n: &str) -> Option<Repeat> {
        [Repeat::One, Repeat::All, Repeat::None]
            .into_iter()
            .find(|r| r.name().eq_ignore_ascii_case(n))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shuffle {
    Sorted,
    Shuffle,
}

impl Shuffle {
    pub fn name(self) -> &'static str {
        match self {
            Shuffle::Sorted => "Sorted",
            Shuffle::Shuffle => "Shuffle",
        }
    }

    pub fn from_name(n: &str) -> Option<Shuffle> {
        [Shuffle::Sorted, Shuffle::Shuffle]
            .into_iter()
            .find(|r| r.name().eq_ignore_ascii_case(n))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueMode {
    Queue,
    QueueNext,
}

/// What a client reports with `Buffering` and `Ready`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The client's clock when it sent this (Unix ms).
    pub when: i64,
    pub position_ticks: i64,
    pub is_playing: bool,
    pub playlist_item: Id,
}

/// A request of a group member (the Jellyfin `SyncPlay/*` calls).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Req {
    /// `SetNewQueue`.
    Play {
        items: Vec<Id>,
        index: i64,
        start_ticks: i64,
    },
    SetPlaylistItem(Id),
    RemoveFromPlaylist {
        ids: Vec<Id>,
        clear: bool,
        clear_playing: bool,
    },
    MovePlaylistItem {
        id: Id,
        new_index: i64,
    },
    Queue {
        items: Vec<Id>,
        mode: QueueMode,
    },
    Unpause,
    Pause,
    Stop,
    Seek(i64),
    Buffer(Report),
    Ready(Report),
    NextItem(Id),
    PreviousItem(Id),
    SetRepeat(Repeat),
    SetShuffle(Shuffle),
    IgnoreWait(bool),
    Ping(i64),
}

impl Req {
    /// Jellyfin's `PlaybackRequestType` name (the `Reason` of a state update).
    pub fn action(&self) -> &'static str {
        match self {
            Req::Play { .. } => "Play",
            Req::SetPlaylistItem(_) => "SetPlaylistItem",
            Req::RemoveFromPlaylist { .. } => "RemoveFromPlaylist",
            Req::MovePlaylistItem { .. } => "MovePlaylistItem",
            Req::Queue { .. } => "Queue",
            Req::Unpause => "Unpause",
            Req::Pause => "Pause",
            Req::Stop => "Stop",
            Req::Seek(_) => "Seek",
            Req::Buffer(_) => "Buffer",
            Req::Ready(_) => "Ready",
            Req::NextItem(_) => "NextItem",
            Req::PreviousItem(_) => "PreviousItem",
            Req::SetRepeat(_) => "SetRepeatMode",
            Req::SetShuffle(_) => "SetShuffleMode",
            Req::IgnoreWait(_) => "IgnoreWait",
            Req::Ping(_) => "Ping",
        }
    }
}

/// One message to one device.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub to: Id,
    /// `SyncPlayCommand` or `SyncPlayGroupUpdate` (the socket `MessageType`).
    pub kind: &'static str,
    pub data: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cast {
    Current,
    All,
    AllExceptCurrent,
    AllReady,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cmd {
    Unpause,
    Pause,
    Stop,
    Seek,
}

impl Cmd {
    fn name(self) -> &'static str {
        match self {
            Cmd::Unpause => "Unpause",
            Cmd::Pause => "Pause",
            Cmd::Stop => "Stop",
            Cmd::Seek => "Seek",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The device row id (= the session id of `/Sessions`).
    pub session: Id,
    pub user: Id,
    pub user_name: String,
    pub ping: i64,
    pub buffering: bool,
    pub ignore_wait: bool,
    /// Without a connection since (Unix ms).
    pub away: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub item: Id,
    pub pid: Id,
    /// Run time in ticks, 0 = unknown.
    run: i64,
}

impl Item {
    fn new(env: &dyn Env, item: Id) -> Item {
        Item {
            item,
            pid: engine_auth::fresh_id(),
            run: env.run_time_ticks(item).unwrap_or(0),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queue {
    pub items: Vec<Item>,
    /// Index of the playing entry; `-1` = none.
    pub playing: i64,
    pub shuffle: Shuffle,
    pub repeat: Repeat,
    /// Entries in their sorted order (to undo a shuffle).
    sorted: Vec<Id>,
    pub last_change: i64,
}

impl Queue {
    fn new() -> Queue {
        Queue {
            items: Vec::new(),
            playing: -1,
            shuffle: Shuffle::Sorted,
            repeat: Repeat::None,
            sorted: Vec::new(),
            last_change: 0,
        }
    }

    fn current(&self) -> Option<&Item> {
        usize::try_from(self.playing)
            .ok()
            .and_then(|i| self.items.get(i))
    }

    fn current_pid(&self) -> Id {
        self.current().map_or(Id::NIL, |i| i.pid)
    }

    fn set(&mut self, env: &dyn Env, items: &[Id], index: i64, now: i64) {
        self.items = items.iter().map(|&item| Item::new(env, item)).collect();
        self.sorted = self.items.iter().map(|i| i.pid).collect();
        self.playing = index;
        self.last_change = now;
        if self.shuffle == Shuffle::Shuffle {
            self.shuffle_rest();
        }
    }

    /// Shuffles everything but the playing entry, which moves to the front.
    fn shuffle_rest(&mut self) {
        let cur = self.current_pid();
        let mut seed = u64::from_le_bytes(
            engine_auth::fresh_id().as_bytes()[..8]
                .try_into()
                .unwrap_or([7; 8]),
        ) | 1;
        let mut rest: Vec<Item> = self
            .items
            .iter()
            .filter(|i| i.pid != cur)
            .cloned()
            .collect();
        for i in (1..rest.len()).rev() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let j = usize::try_from(seed % (i as u64 + 1)).unwrap_or(0);
            rest.swap(i, j);
        }
        let mut out: Vec<Item> = self
            .items
            .iter()
            .filter(|i| i.pid == cur)
            .cloned()
            .collect();
        out.extend(rest);
        self.items = out;
        self.playing = if self.items.is_empty() { -1 } else { 0 };
    }

    fn unshuffle(&mut self) {
        let cur = self.current_pid();
        let order = self.sorted.clone();
        self.items
            .sort_by_key(|i| order.iter().position(|p| *p == i.pid).unwrap_or(usize::MAX));
        self.playing = self
            .items
            .iter()
            .position(|i| i.pid == cur)
            .map_or(-1, |p| p as i64);
    }

    fn set_playing_by_pid(&mut self, pid: Id) -> bool {
        match self.items.iter().position(|i| i.pid == pid) {
            Some(p) => {
                self.playing = p as i64;
                true
            }
            None => false,
        }
    }

    fn next(&mut self) -> bool {
        let len = self.items.len() as i64;
        if len == 0 || self.playing < 0 {
            return false;
        }
        if self.repeat == Repeat::One {
            return true;
        }
        if self.playing + 1 < len {
            self.playing += 1;
            true
        } else if self.repeat == Repeat::All {
            self.playing = 0;
            true
        } else {
            false
        }
    }

    fn previous(&mut self) -> bool {
        let len = self.items.len() as i64;
        if len == 0 || self.playing < 0 {
            return false;
        }
        if self.repeat == Repeat::One {
            return true;
        }
        if self.playing > 0 {
            self.playing -= 1;
            true
        } else if self.repeat == Repeat::All {
            self.playing = len - 1;
            true
        } else {
            false
        }
    }
}

/// The context of one request: who asked, when, and what goes out.
struct Cx<'a> {
    env: &'a dyn Env,
    who: Id,
    now: i64,
    out: Vec<Out>,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub id: Id,
    pub name: String,
    state: State,
    queue: Queue,
    position_ticks: i64,
    run_time_ticks: i64,
    /// Unix ms of the last position update (in the future while a start delay runs).
    last_activity: i64,
    members: Vec<Member>,
    pub last_updated: i64,
    /// The user who created the group (a per-person limit counts these).
    pub owner: Id,
    /// The last accepted `Req::Play`: who, when, items, index.
    last_play: Option<(Id, i64, Vec<Id>, i64)>,
}

fn ticks_of_ms(ms: i64) -> i64 {
    ms.saturating_mul(TICKS_PER_MS)
}

impl Group {
    pub fn new(id: Id, name: String, now: i64) -> Group {
        Group {
            id,
            name,
            state: State::Idle,
            queue: Queue::new(),
            position_ticks: 0,
            run_time_ticks: 0,
            last_activity: now,
            members: Vec::new(),
            last_updated: now,
            owner: Id::NIL,
            last_play: None,
        }
    }

    pub fn kind(&self) -> Kind {
        self.state.kind()
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    pub fn position_ticks(&self) -> i64 {
        self.position_ticks
    }

    pub fn run_time_ticks(&self) -> i64 {
        self.run_time_ticks
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub fn has(&self, session: Id) -> bool {
        self.members.iter().any(|m| m.session == session)
    }

    pub fn queue_items(&self) -> Vec<Id> {
        self.queue.items.iter().map(|i| i.item).collect()
    }

    /// The Jellyfin `GroupInfoDto`.
    pub fn info(&self, now: i64) -> Value {
        let mut names: Vec<&str> = Vec::new();
        for m in &self.members {
            if !names.contains(&m.user_name.as_str()) {
                names.push(&m.user_name);
            }
        }
        json!({
            "GroupId": self.id,
            "GroupName": self.name,
            "State": self.kind().name(),
            "Participants": names,
            "LastUpdatedAt": format_unix_ms(now),
        })
    }

    // ---- building blocks ----

    fn targets(&self, cast: Cast, from: Id) -> Vec<Id> {
        self.members
            .iter()
            .filter(|m| match cast {
                Cast::Current => m.session == from,
                Cast::All => true,
                Cast::AllExceptCurrent => m.session != from,
                Cast::AllReady => !m.buffering,
            })
            .map(|m| m.session)
            .collect()
    }

    fn send_update(&self, cx: &mut Cx, cast: Cast, kind: &str, data: Value) {
        let body = json!({"GroupId": self.id, "Type": kind, "Data": data});
        for to in self.targets(cast, cx.who) {
            cx.out.push(Out {
                to,
                kind: "SyncPlayGroupUpdate",
                data: body.clone(),
            });
        }
    }

    fn command_at(&self, cx: &Cx, c: Cmd, when: i64) -> Value {
        json!({
            "GroupId": self.id,
            "PlaylistItemId": self.queue.current_pid(),
            "When": format_unix_ms(when),
            "PositionTicks": self.position_ticks,
            "Command": c.name(),
            "EmittedAt": format_unix_ms(cx.now),
        })
    }

    fn send_cmd(&self, cx: &mut Cx, cast: Cast, c: Cmd) {
        self.send_cmd_at(cx, cast, c, self.last_activity);
    }

    fn send_cmd_at(&self, cx: &mut Cx, cast: Cast, c: Cmd, when: i64) {
        let body = self.command_at(cx, c, when);
        for to in self.targets(cast, cx.who) {
            cx.out.push(Out {
                to,
                kind: "SyncPlayCommand",
                data: body.clone(),
            });
        }
    }

    fn state_update(&self, cx: &mut Cx, reason: &Req) {
        let d = json!({"State": self.kind().name(), "Reason": reason.action()});
        self.send_update(cx, Cast::All, "StateUpdate", d);
    }

    fn queue_update(&mut self, cx: &mut Cx, cast: Cast, reason: &str) {
        let mut start = self.position_ticks;
        let playing = self.kind() == Kind::Playing;
        if playing {
            start = self.sanitize(start + ticks_of_ms((cx.now - self.last_activity).max(0)));
            // Clients count on from `LastUpdate`, so it has to name the moment of the position.
            self.queue.last_change = self.queue.last_change.max(cx.now);
        }
        let d = json!({
            "Reason": reason,
            "LastUpdate": format_unix_ms(self.queue.last_change),
            "Playlist": self.queue.items.iter()
                .map(|i| json!({"ItemId": i.item, "PlaylistItemId": i.pid}))
                .collect::<Vec<_>>(),
            "PlayingItemIndex": self.queue.playing,
            "StartPositionTicks": start,
            "IsPlaying": playing,
            "ShuffleMode": self.queue.shuffle.name(),
            "RepeatMode": self.queue.repeat.name(),
        });
        self.send_update(cx, cast, "PlayQueue", d);
    }

    fn set_buffering(&mut self, who: Id, b: bool) {
        for m in self.members.iter_mut().filter(|m| m.session == who) {
            m.buffering = b;
        }
    }

    fn set_all_buffering(&mut self, b: bool) {
        for m in &mut self.members {
            m.buffering = b && m.away.is_none();
        }
    }

    /// Does anybody still hold the group back?
    fn is_buffering(&self) -> bool {
        self.members
            .iter()
            .any(|m| m.buffering && !m.ignore_wait && m.away.is_none())
    }

    fn highest_ping(&self) -> i64 {
        self.members
            .iter()
            .filter(|m| m.away.is_none())
            .map(|m| m.ping)
            .max()
            .unwrap_or(DEFAULT_PING_MS)
    }

    fn sanitize(&self, ticks: i64) -> i64 {
        let t = ticks.max(0);
        if self.run_time_ticks > 0 {
            t.min(self.run_time_ticks)
        } else {
            t
        }
    }

    /// Plays the elapsed time into the position and stops the clock (never backwards: while a
    /// start delay runs, `last_activity` is still in the future).
    fn freeze_position(&mut self, now: i64) {
        let elapsed = now - self.last_activity;
        self.last_activity = now;
        let p = self.position_ticks + ticks_of_ms(elapsed.max(0));
        self.position_ticks = self.sanitize(p);
    }

    fn restart_current_item(&mut self, now: i64) {
        self.position_ticks = 0;
        self.last_activity = now;
    }

    fn load_run_time(&mut self) {
        self.run_time_ticks = self.queue.current().map_or(0, |i| i.run);
    }

    fn all_may_play(&self, env: &dyn Env, items: &[Id]) -> bool {
        self.members
            .iter()
            .all(|m| items.iter().all(|i| env.may_play(m.user, *i)))
    }

    /// The asker hears that somebody here lacks the title; that person hears nothing.
    fn refuse_items(&self, cx: &mut Cx) {
        self.send_update(cx, Cast::Current, "LibraryAccessDenied", json!(""));
    }

    fn set_play_queue(&mut self, cx: &mut Cx, items: &[Id], index: i64, start: i64) -> bool {
        if items.is_empty() || items.len() > MAX_QUEUE || index < 0 || index >= items.len() as i64 {
            return false;
        }
        if !self.all_may_play(cx.env, items) {
            self.refuse_items(cx);
            return false;
        }
        self.last_play = Some((cx.who, cx.now, items.to_vec(), index));
        self.queue.set(cx.env, items, index, cx.now);
        self.load_run_time();
        self.position_ticks = self.sanitize(start);
        self.last_activity = cx.now;
        true
    }

    fn set_playing_item(&mut self, cx: &Cx, pid: Id) -> bool {
        let ok = self.queue.set_playing_by_pid(pid);
        if ok {
            self.queue.last_change = cx.now;
            self.load_run_time();
            self.restart_current_item(cx.now);
        }
        ok
    }

    fn go(&mut self, cx: &mut Cx, st: State, req: &Req, prev: Kind) {
        self.state = st;
        self.dispatch(cx, req, prev);
    }

    /// Back to the state the request came from (a request that could not be applied).
    fn restore(&mut self, prev: Kind) {
        self.state = match prev {
            Kind::Playing => State::playing(),
            Kind::Paused => State::Paused,
            Kind::Idle => State::Idle,
            Kind::Waiting => self.state.clone(),
        };
    }

    // ---- joining and leaving ----

    /// Adds a member (the caller made sure they are not in another group).
    pub fn join(&mut self, env: &dyn Env, m: Member, now: i64, created: bool) -> Vec<Out> {
        let who = m.session;
        self.members.push(m);
        self.announce(env, who, now, created)
    }

    /// The member's connection broke. The seat stays, and nobody waits for it meanwhile.
    pub fn connection_lost(&mut self, env: &dyn Env, who: Id, now: i64) -> Vec<Out> {
        let Some(m) = self.members.iter_mut().find(|m| m.session == who) else {
            return Vec::new();
        };
        m.away.get_or_insert(now);
        m.buffering = false;
        let mut cx = Cx {
            env,
            who,
            now,
            out: Vec::new(),
        };
        self.settle(&mut cx);
        cx.out
    }

    /// Members whose connection is gone for longer than [`AWAY_MS`].
    pub fn given_up(&self, now: i64) -> Vec<Id> {
        self.members
            .iter()
            .filter(|m| m.away.is_some_and(|t| now - t > AWAY_MS))
            .map(|m| m.session)
            .collect()
    }

    /// A member that lost its connection is back: it alone gets the group's state and is brought
    /// to where the group is. The others go on and hear nothing (nobody left, so nobody joined).
    pub fn rejoin(&mut self, env: &dyn Env, who: Id, now: i64) -> Vec<Out> {
        let waiting = self.kind() == Kind::Waiting;
        let Some(m) = self.members.iter_mut().find(|m| m.session == who) else {
            return Vec::new();
        };
        m.away = None;
        // Its next report says whether it is ready.
        m.buffering = waiting;
        let mut cx = Cx {
            env,
            who,
            now,
            out: Vec::new(),
        };
        self.send_update(&mut cx, Cast::Current, "GroupJoined", self.info(now));
        if self.kind() != Kind::Idle {
            self.queue_update(&mut cx, Cast::Current, "NewPlaylist");
        }
        let c = match self.kind() {
            Kind::Idle => Cmd::Stop,
            Kind::Waiting | Kind::Paused => Cmd::Pause,
            Kind::Playing => Cmd::Unpause,
        };
        self.send_cmd(&mut cx, Cast::Current, c);
        self.settle(&mut cx);
        self.last_updated = now;
        cx.out
    }

    fn announce(&mut self, env: &dyn Env, who: Id, now: i64, created: bool) -> Vec<Out> {
        let name = self
            .members
            .iter()
            .find(|m| m.session == who)
            .map(|m| m.user_name.clone())
            .unwrap_or_default();
        let mut cx = Cx {
            env,
            who,
            now,
            out: Vec::new(),
        };
        self.send_update(&mut cx, Cast::Current, "GroupJoined", self.info(now));
        if !created {
            self.send_update(&mut cx, Cast::AllExceptCurrent, "UserJoined", json!(name));
        }
        match self.state.kind() {
            Kind::Idle => self.send_cmd(&mut cx, Cast::Current, Cmd::Stop),
            Kind::Paused | Kind::Playing => {
                let prev = self.kind();
                self.state = State::waiting(now);
                self.waiting_joined(&mut cx, prev);
            }
            Kind::Waiting => {
                if let State::Waiting(w) = &mut self.state {
                    w.since = now;
                }
                self.waiting_joined(&mut cx, Kind::Waiting);
            }
        }
        // A joiner that does not hold the group back must not leave it waiting for nobody.
        self.settle(&mut cx);
        self.last_updated = now;
        cx.out
    }

    fn waiting_joined(&mut self, cx: &mut Cx, prev: Kind) {
        self.note_initial(prev);
        if prev == Kind::Playing {
            if let State::Waiting(w) = &mut self.state {
                w.resume = true;
            }
            self.freeze_position(cx.now);
        }
        self.queue_update(cx, Cast::Current, "NewPlaylist");
        self.set_buffering(cx.who, true);
        self.send_cmd(cx, Cast::AllReady, Cmd::Pause);
    }

    /// Removes a member. Returns what to send; the caller drops the group when it is empty.
    pub fn leave(&mut self, env: &dyn Env, who: Id, now: i64) -> Vec<Out> {
        let Some(name) = self
            .members
            .iter()
            .find(|m| m.session == who)
            .map(|m| m.user_name.clone())
        else {
            return Vec::new();
        };
        let mut cx = Cx {
            env,
            who,
            now,
            out: Vec::new(),
        };
        if let State::Waiting(w) = self.state.clone() {
            self.set_buffering(who, false);
            if !self.is_buffering() {
                if w.resume {
                    self.go(&mut cx, State::playing(), &Req::Unpause, Kind::Waiting);
                } else {
                    self.state = State::Paused;
                }
            }
        }
        self.members.retain(|m| m.session != who);
        let gid = self.id.to_string();
        let body =
            |kind: &str, data: Value| json!({"GroupId": self.id, "Type": kind, "Data": data});
        cx.out.push(Out {
            to: who,
            kind: "SyncPlayGroupUpdate",
            data: body("GroupLeft", json!(gid)),
        });
        for m in &self.members {
            cx.out.push(Out {
                to: m.session,
                kind: "SyncPlayGroupUpdate",
                data: body("UserLeft", json!(name)),
            });
        }
        self.last_updated = now;
        // The last one out may leave a wait nobody can finish.
        self.settle(&mut cx);
        cx.out
    }

    // ---- requests ----

    /// Applies a request of a member and says what to send.
    pub fn handle(&mut self, env: &dyn Env, who: Id, req: Req, now: i64) -> Vec<Out> {
        if !self.has(who) {
            return Vec::new();
        }
        let mut cx = Cx {
            env,
            who,
            now,
            out: Vec::new(),
        };
        let before = self.kind();
        match &req {
            Req::Ping(p) => {
                for m in self.members.iter_mut().filter(|m| m.session == who) {
                    m.ping = (*p).clamp(0, MAX_PING_MS);
                }
            }
            Req::IgnoreWait(b) => {
                let waiting = self.kind() == Kind::Waiting;
                for m in self.members.iter_mut().filter(|m| m.session == who) {
                    m.ignore_wait = *b;
                    // Outside a wait nobody is held back: the flag would go stale.
                    if *b || !waiting {
                        m.buffering = false;
                    }
                }
            }
            Req::SetRepeat(r) => {
                self.queue.repeat = *r;
                self.queue.last_change = now;
                self.queue_update(&mut cx, Cast::All, "RepeatMode");
            }
            Req::SetShuffle(s) => {
                self.queue.shuffle = *s;
                self.queue.last_change = now;
                match s {
                    Shuffle::Shuffle => self.queue.shuffle_rest(),
                    Shuffle::Sorted => self.queue.unshuffle(),
                }
                self.queue_update(&mut cx, Cast::All, "ShuffleMode");
            }
            Req::MovePlaylistItem { id, new_index } => {
                if let Some(from) = self.queue.items.iter().position(|i| i.pid == *id) {
                    let cur = self.queue.current_pid();
                    let it = self.queue.items.remove(from);
                    let to = usize::try_from((*new_index).max(0))
                        .unwrap_or(0)
                        .min(self.queue.items.len());
                    self.queue.items.insert(to, it);
                    self.queue.playing = self
                        .queue
                        .items
                        .iter()
                        .position(|i| i.pid == cur)
                        .map_or(-1, |p| p as i64);
                    self.queue.last_change = now;
                    self.queue_update(&mut cx, Cast::All, "MoveItem");
                }
            }
            Req::Queue { items, mode } => self.queue_add(&mut cx, items, *mode),
            Req::RemoveFromPlaylist {
                ids,
                clear,
                clear_playing,
            } => self.queue_remove(&mut cx, ids, *clear, *clear_playing),
            Req::Play { items, index, .. } if self.same_play(who, items, *index, now) => {}
            _ => {
                let prev = self.kind();
                self.dispatch(&mut cx, &req, prev);
            }
        }
        if self.kind() != before || !cx.out.is_empty() {
            self.last_updated = now;
        }
        self.settle(&mut cx);
        cx.out
    }

    /// Did another member set exactly this just now?
    fn same_play(&self, who: Id, items: &[Id], index: i64, now: i64) -> bool {
        self.last_play.as_ref().is_some_and(|(by, at, old, i)| {
            *by != who
                && now - at < SAME_PLAY_MS
                && *i == index
                && old == items
                && self.kind() != Kind::Idle
                && self.queue.items.len() == items.len()
        })
    }

    fn queue_add(&mut self, cx: &mut Cx, items: &[Id], mode: QueueMode) {
        if items.is_empty() || self.queue.items.len() + items.len() > MAX_QUEUE {
            return;
        }
        if !self.all_may_play(cx.env, items) {
            return self.refuse_items(cx);
        }
        if self.queue.items.is_empty() {
            let req = Req::Play {
                items: items.to_vec(),
                index: 0,
                start_ticks: 0,
            };
            let prev = self.kind();
            self.dispatch(cx, &req, prev);
            return;
        }
        let at = match mode {
            QueueMode::Queue => self.queue.items.len(),
            QueueMode::QueueNext => usize::try_from(self.queue.playing + 1)
                .unwrap_or(0)
                .min(self.queue.items.len()),
        };
        let new: Vec<Item> = items.iter().map(|&i| Item::new(cx.env, i)).collect();
        self.queue.sorted.extend(new.iter().map(|i| i.pid));
        for (k, it) in new.into_iter().enumerate() {
            self.queue.items.insert(at + k, it);
        }
        self.queue.last_change = cx.now;
        let reason = if mode == QueueMode::Queue {
            "Queue"
        } else {
            "QueueNext"
        };
        self.queue_update(cx, Cast::All, reason);
    }

    fn queue_remove(&mut self, cx: &mut Cx, ids: &[Id], clear: bool, clear_playing: bool) {
        let cur = self.queue.current_pid();
        let was_playing = self.kind() == Kind::Playing;
        let playing_removed;
        if clear {
            playing_removed = clear_playing;
            if clear_playing {
                self.queue.items.clear();
                self.queue.sorted.clear();
                self.queue.playing = -1;
            } else {
                self.queue.items.retain(|i| i.pid == cur);
                self.queue.sorted.retain(|p| *p == cur);
                self.queue.playing = i64::from(!self.queue.items.is_empty()) - 1;
            }
        } else {
            let before = self.queue.items.len();
            self.queue.items.retain(|i| !ids.contains(&i.pid));
            self.queue.sorted.retain(|p| !ids.contains(p));
            if self.queue.items.len() == before {
                return;
            }
            playing_removed = ids.contains(&cur);
            if playing_removed {
                // The entry that took the place of the removed one plays now.
                let at = self.queue.playing.max(0) as usize;
                self.queue.playing = if self.queue.items.is_empty() {
                    -1
                } else {
                    at.min(self.queue.items.len() - 1) as i64
                };
            } else {
                self.queue.playing = self
                    .queue
                    .items
                    .iter()
                    .position(|i| i.pid == cur)
                    .map_or(-1, |p| p as i64);
            }
        }
        self.queue.last_change = cx.now;
        self.queue_update(cx, Cast::All, "RemoveItems");
        if playing_removed {
            self.load_run_time();
            self.restart_current_item(cx.now);
            if self.queue.items.is_empty() {
                self.state = State::Idle;
                self.set_all_buffering(false);
                self.send_cmd(cx, Cast::All, Cmd::Stop);
            } else {
                let mut w = Wait {
                    resume: was_playing,
                    initial: None,
                    jumped: true,
                    since: cx.now,
                };
                w.initial = Some(Kind::Waiting);
                self.state = State::Waiting(w);
                self.set_all_buffering(true);
            }
        }
    }

    /// Takes a waiting group that nobody holds back out of its wait (a client left, or all
    /// stragglers opted out): it plays or pauses as planned.
    fn settle(&mut self, cx: &mut Cx) {
        if let State::Waiting(w) = self.state.clone()
            && !self.is_buffering()
            && !self.members.is_empty()
        {
            self.set_all_buffering(false);
            if w.resume {
                let who = self.members[0].session;
                let saved = cx.who;
                cx.who = who;
                self.go(cx, State::playing(), &Req::Unpause, Kind::Waiting);
                cx.who = saved;
            } else {
                self.state = State::Paused;
                self.send_cmd(cx, Cast::All, Cmd::Pause);
            }
        }
    }

    /// Time passes: a group that waits too long for a silent client goes on without it.
    pub fn tick(&mut self, env: &dyn Env, now: i64) -> Vec<Out> {
        let State::Waiting(w) = &self.state else {
            return Vec::new();
        };
        if now - w.since < WAIT_TIMEOUT_MS || self.members.is_empty() {
            return Vec::new();
        }
        let mut cx = Cx {
            env,
            who: self.members[0].session,
            now,
            out: Vec::new(),
        };
        self.set_all_buffering(false);
        self.settle(&mut cx);
        self.last_updated = now;
        cx.out
    }

    fn note_initial(&mut self, prev: Kind) {
        if let State::Waiting(w) = &mut self.state {
            w.initial.get_or_insert(prev);
        }
    }

    fn dispatch(&mut self, cx: &mut Cx, req: &Req, prev: Kind) {
        match self.state.kind() {
            Kind::Idle => self.in_idle(cx, req, prev),
            Kind::Waiting => self.in_waiting(cx, req, prev),
            Kind::Paused => self.in_paused(cx, req, prev),
            Kind::Playing => self.in_playing(cx, req, prev),
        }
    }

    fn in_idle(&mut self, cx: &mut Cx, req: &Req, prev: Kind) {
        // Nothing to start without an item.
        let empty = self.queue.current().is_none();
        match req {
            Req::Play { .. } => self.go(cx, State::waiting(cx.now), req, Kind::Idle),
            Req::SetPlaylistItem(_) | Req::Unpause | Req::NextItem(_) | Req::PreviousItem(_)
                if !empty =>
            {
                self.go(cx, State::waiting(cx.now), req, Kind::Idle);
            }
            _ => {
                let cast = if prev == Kind::Idle {
                    Cast::Current
                } else {
                    Cast::All
                };
                self.send_cmd(cx, cast, Cmd::Stop);
            }
        }
    }

    fn in_paused(&mut self, cx: &mut Cx, req: &Req, prev: Kind) {
        match req {
            Req::Play { .. }
            | Req::SetPlaylistItem(_)
            | Req::Seek(_)
            | Req::Buffer(_)
            | Req::NextItem(_)
            | Req::PreviousItem(_) => self.go(cx, State::waiting(cx.now), req, Kind::Paused),
            Req::Unpause => self.go(cx, State::playing(), req, Kind::Paused),
            Req::Pause => {
                if prev != Kind::Paused {
                    self.freeze_position(cx.now);
                    self.send_cmd(cx, Cast::All, Cmd::Pause);
                    self.state_update(cx, req);
                } else {
                    self.send_cmd(cx, Cast::Current, Cmd::Pause);
                }
            }
            Req::Stop => self.go(cx, State::Idle, req, Kind::Paused),
            Req::Ready(_) => {
                if prev == Kind::Paused {
                    self.send_cmd(cx, Cast::Current, Cmd::Pause);
                } else if prev == Kind::Waiting {
                    self.send_cmd(cx, Cast::All, Cmd::Pause);
                    self.state_update(cx, req);
                }
            }
            _ => {}
        }
    }

    fn in_playing(&mut self, cx: &mut Cx, req: &Req, prev: Kind) {
        match req {
            Req::Play { .. }
            | Req::SetPlaylistItem(_)
            | Req::Seek(_)
            | Req::NextItem(_)
            | Req::PreviousItem(_) => self.go(cx, State::waiting(cx.now), req, Kind::Playing),
            Req::Buffer(_) => {
                if let State::Playing { ignore_until } = self.state
                    && cx.now < ignore_until
                {
                    return;
                }
                self.go(cx, State::waiting(cx.now), req, Kind::Playing);
            }
            Req::Unpause => {
                if prev != Kind::Playing {
                    let delay = (self.highest_ping() * 2).max(DEFAULT_PING_MS);
                    self.last_activity = cx.now + delay;
                    self.send_cmd(cx, Cast::All, Cmd::Unpause);
                    self.state_update(cx, req);
                } else {
                    self.send_cmd(cx, Cast::Current, Cmd::Unpause);
                }
            }
            Req::Pause => self.go(cx, State::Paused, req, Kind::Playing),
            Req::Stop => self.go(cx, State::Idle, req, Kind::Playing),
            Req::Ready(_) => {
                if prev == Kind::Playing {
                    self.send_cmd(cx, Cast::Current, Cmd::Unpause);
                } else if prev == Kind::Waiting {
                    self.state_update(cx, req);
                }
            }
            _ => {}
        }
    }

    fn in_waiting(&mut self, cx: &mut Cx, req: &Req, prev: Kind) {
        self.note_initial(prev);
        let State::Waiting(mut w) = self.state.clone() else {
            return;
        };
        match req {
            Req::Play {
                items,
                index,
                start_ticks,
            } => {
                w.resume = true;
                w.since = cx.now;
                let ok = self.set_play_queue(cx, items, *index, *start_ticks);
                w.jumped = ok;
                if !ok {
                    return self.restore(prev);
                }
                self.state = State::Waiting(w);
                self.queue_update(cx, Cast::All, "NewPlaylist");
                self.set_all_buffering(true);
            }
            Req::SetPlaylistItem(pid) => {
                w.resume = true;
                w.since = cx.now;
                let ok = self.set_playing_item(cx, *pid);
                w.jumped = ok;
                if !ok {
                    return self.restore(prev);
                }
                self.state = State::Waiting(w);
                self.queue_update(cx, Cast::All, "SetCurrentItem");
                self.set_all_buffering(true);
            }
            Req::Unpause => {
                if prev == Kind::Idle {
                    w.resume = true;
                    w.jumped = true;
                    self.state = State::Waiting(w);
                    self.restart_current_item(cx.now);
                    self.queue_update(cx, Cast::All, "NewPlaylist");
                    self.set_all_buffering(true);
                } else if w.resume {
                    // Unpause forces the start: whoever is not ready is left behind.
                    self.set_all_buffering(false);
                    let st = State::Playing {
                        ignore_until: cx.now + IGNORE_BUFFERING_MS,
                    };
                    self.go(cx, st, req, Kind::Waiting);
                } else {
                    w.resume = true;
                    self.state = State::Waiting(w);
                    self.state_update(cx, req);
                }
            }
            Req::Pause => {
                w.resume = false;
                self.state = State::Waiting(w);
                self.state_update(cx, req);
            }
            Req::Stop => self.go(cx, State::Idle, req, Kind::Waiting),
            Req::Seek(t) => {
                match prev {
                    Kind::Playing => w.resume = true,
                    Kind::Paused => w.resume = false,
                    _ => {}
                }
                w.jumped = true;
                w.since = cx.now;
                self.state = State::Waiting(w);
                self.position_ticks = self.sanitize(*t);
                self.last_activity = cx.now;
                self.send_cmd(cx, Cast::All, Cmd::Seek);
                self.set_all_buffering(true);
                self.state_update(cx, req);
            }
            Req::Buffer(r) => self.waiting_buffer(cx, req, r, prev, w),
            Req::Ready(r) => self.waiting_ready(cx, req, r, w),
            Req::NextItem(pid) | Req::PreviousItem(pid) => {
                w.resume = true;
                if *pid != self.queue.current_pid() {
                    self.state = State::Waiting(w);
                    return;
                }
                let (moved, reason) = if matches!(req, Req::NextItem(_)) {
                    (self.queue.next(), "NextItem")
                } else {
                    (self.queue.previous(), "PreviousItem")
                };
                w.jumped = moved;
                w.since = cx.now;
                if !moved {
                    return self.restore(prev);
                }
                self.state = State::Waiting(w);
                self.load_run_time();
                self.restart_current_item(cx.now);
                self.queue.last_change = cx.now;
                self.queue_update(cx, Cast::All, reason);
                self.set_all_buffering(true);
            }
            _ => {}
        }
    }

    fn waiting_buffer(&mut self, cx: &mut Cx, req: &Req, r: &Report, prev: Kind, mut w: Wait) {
        if r.playlist_item != self.queue.current_pid() {
            self.queue_update(cx, Cast::Current, "SetCurrentItem");
            self.set_buffering(cx.who, true);
            return;
        }
        match prev {
            Kind::Playing => {
                w.resume = true;
                self.state = State::Waiting(w);
                self.set_buffering(cx.who, true);
                self.freeze_position(cx.now);
                self.send_cmd(cx, Cast::AllReady, Cmd::Pause);
            }
            Kind::Paused => {
                w.resume = false;
                self.state = State::Waiting(w);
                self.set_buffering(cx.who, true);
                self.send_cmd(cx, Cast::Current, Cmd::Pause);
            }
            Kind::Waiting => {
                self.set_buffering(cx.who, true);
                if !w.resume {
                    self.send_cmd(cx, Cast::Current, Cmd::Pause);
                }
            }
            Kind::Idle => {}
        }
        self.state_update(cx, req);
    }

    fn waiting_ready(&mut self, cx: &mut Cx, req: &Req, r: &Report, w: Wait) {
        if r.playlist_item != self.queue.current_pid() {
            self.queue_update(cx, Cast::Current, "SetCurrentItem");
            self.set_buffering(cx.who, true);
            return;
        }
        let now = cx.now;
        // The client's report is old by now; count the delay in, but never trust a client
        // whose clock is far off.
        let mut elapsed = now - r.when;
        if elapsed.abs() > TIME_SYNC_OFFSET_MS || !r.is_playing {
            elapsed = 0;
        }
        let req_ticks = self.sanitize(r.position_ticks);
        let client_pos = req_ticks + ticks_of_ms(elapsed);
        let delay_ticks = self.position_ticks - client_pos;
        let max_ticks = ticks_of_ms(MAX_PLAYBACK_OFFSET_MS);
        if w.resume {
            let allowed = if r.is_playing && !w.jumped {
                ticks_of_ms(MAX_CATCH_UP_OFFSET_MS)
            } else {
                max_ticks
            };
            if delay_ticks.abs() > allowed {
                // Not ready: it has not applied the position.
                self.set_buffering(cx.who, true);
                self.send_cmd(cx, Cast::Current, Cmd::Seek);
                self.state_update(cx, req);
                return;
            }
            self.set_buffering(cx.who, false);
            let delay_ms = delay_ticks / TICKS_PER_MS;
            if self.is_buffering() {
                // The others are not ready yet: this client waits paused.
                self.send_cmd_at(cx, Cast::Current, Cmd::Pause, now + delay_ms);
            } else {
                let ping2 = self.highest_ping() * 2;
                if delay_ms > ping2 {
                    // The client that was buffering is catching up; the others resume now.
                    self.last_activity = now + delay_ms;
                    let cast = if r.is_playing {
                        Cast::AllExceptCurrent
                    } else {
                        Cast::All
                    };
                    self.send_cmd(cx, cast, Cmd::Unpause);
                } else {
                    self.last_activity = now + ping2.max(DEFAULT_PING_MS);
                    self.send_cmd(cx, Cast::All, Cmd::Unpause);
                }
                self.go(cx, State::playing(), req, Kind::Waiting);
            }
        } else {
            if (self.position_ticks - req_ticks).abs() > max_ticks {
                self.set_buffering(cx.who, true);
                self.send_cmd(cx, Cast::Current, Cmd::Seek);
                self.state_update(cx, req);
                return;
            }
            self.set_buffering(cx.who, false);
            if !self.is_buffering() {
                self.state = State::Paused;
                match w.initial {
                    Some(Kind::Playing) => {
                        self.go(cx, State::Paused, &Req::Pause, Kind::Waiting);
                    }
                    Some(Kind::Paused) => self.go(cx, State::Paused, req, Kind::Waiting),
                    _ => {}
                }
            }
        }
    }

    /// Checks the invariants every request must keep; the property test calls it.
    pub fn check(&self) -> Result<(), String> {
        let len = self.queue.items.len() as i64;
        if self.queue.playing < -1 || (len > 0 && self.queue.playing >= len) {
            return Err(format!("queue index {} of {len}", self.queue.playing));
        }
        if len == 0 && self.queue.playing != -1 {
            return Err("index without entries".into());
        }
        if self.position_ticks < 0 {
            return Err("negative position".into());
        }
        if self.run_time_ticks > 0 && self.position_ticks > self.run_time_ticks {
            return Err("position beyond the end".into());
        }
        match &self.state {
            State::Idle => {}
            State::Waiting(_) => {
                if !self.members.is_empty() && !self.is_buffering() {
                    return Err("waiting for nobody".into());
                }
            }
            State::Paused | State::Playing { .. } => {
                if self.queue.current().is_none() {
                    return Err("playing without an item".into());
                }
                if self.is_buffering() {
                    return Err("a buffering member while paused or playing".into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
