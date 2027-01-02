//! Live sessions: who is playing what right now. Held in memory only, fed by the `Playing`
//! reports; the device rows say who is signed in. Start and stop also go to `play_event`.

use std::collections::HashMap;

use engine_domain::{Device, EngineError, Id, PlayEvent, Result};

use crate::library::ItemView;
use crate::play::{PlayExtra, ProgressKind, ProgressReport};
use crate::settings::Key;
use crate::{Core, Session};

/// An entry nobody reported for this long is dropped (a player that crashed).
const LIVE_STALE_MS: i64 = 10 * 60_000;
/// A live entry updated within this long counts as "someone is playing".
const PLAYING_FRESH_MS: i64 = 90_000;
/// A stream request served within this long counts as "someone is playing".
const STREAM_FRESH_MS: i64 = 60_000;

/// `/Sessions` lists devices seen within this time by default.
const ACTIVE_MS: i64 = 60 * 60_000;
/// A device without an open socket that sent no request for this long is a dead session (as
/// Jellyfin's HTTP controller, which uses 10 minutes) and is not listed. `last_seen_at` is
/// written at most once a minute, so this must stay well above that. A playing device reports
/// every few seconds, so it never gets here.
const OFFLINE_IDLE_MS: i64 = 5 * 60_000;
/// A progress step counts as watched only when the position moved no further than the wall
/// clock allowed (plus this slack); a bigger jump is a seek.
const PING_SLACK_MS: i64 = 2_000;

/// The playing state of one device.
#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub item: Id,
    pub position_ms: i64,
    pub extra: PlayExtra,
    pub started_at: i64,
    pub updated_at: i64,
    /// Play time of this session without pauses and seeks (for the history's stop row).
    pub watched_ms: i64,
}

impl NowPlaying {
    /// The playing position at `now`: the last report moved on by the clock while not paused, as
    /// Jellyfin's session does between two reports (`SessionInfo.StartAutomaticProgress`, 1 s per
    /// second), never past `runtime_ms` and at most [`PLAYING_FRESH_MS`] past the report (a
    /// player that went quiet does not run on). The stored report stays as it was.
    pub fn position_at(&self, now: i64, runtime_ms: Option<i64>) -> i64 {
        if self.extra.paused {
            return self.position_ms;
        }
        let pos = self.position_ms + (now - self.updated_at).clamp(0, PLAYING_FRESH_MS);
        match runtime_ms.filter(|r| *r > 0) {
            Some(r) if pos > r => r.max(self.position_ms),
            _ => pos,
        }
    }

    /// The watched time after a report at `pos` / `now`: the step since the last report counts
    /// when the player was playing and the position moved forward at play speed.
    fn watched_after(&self, pos: i64, now: i64) -> i64 {
        let (dpos, dwall) = (pos - self.position_ms, now - self.updated_at);
        let step = if !self.extra.paused && dpos > 0 && dpos <= dwall + PING_SLACK_MS {
            dpos
        } else {
            0
        };
        self.watched_ms + step
    }
}

/// What a device reported it can do (`ClientCapabilitiesDto`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceCaps {
    pub playable_media_types: Vec<String>,
    pub supported_commands: Vec<String>,
    pub supports_media_control: bool,
}

impl DeviceCaps {
    /// At most this many names, each at most this long: a client cannot grow the server's memory.
    const MAX_NAMES: usize = 64;
    const MAX_NAME_LEN: usize = 64;

    /// The reported names, cut to the limits.
    pub fn bounded(mut self) -> Self {
        for list in [&mut self.playable_media_types, &mut self.supported_commands] {
            list.retain(|n| !n.is_empty() && n.len() <= Self::MAX_NAME_LEN);
            list.truncate(Self::MAX_NAMES);
        }
        self
    }
}

/// One entry of `/Sessions`.
#[derive(Debug, Clone)]
pub struct SessionView {
    pub device: Device,
    pub user_name: String,
    pub now_playing: Option<(NowPlaying, ItemView)>,
    /// What the device reported, if it did.
    pub caps: Option<DeviceCaps>,
    /// A socket of the device is open: it can be told what to do.
    pub online: bool,
}

/// The play method as one of the three known values, else nothing.
fn canonical_method(m: &str) -> Option<String> {
    ["DirectPlay", "DirectStream", "Transcode"]
        .iter()
        .find(|k| k.eq_ignore_ascii_case(m))
        .map(|k| (*k).to_owned())
}

impl Core {
    fn caps(&self) -> std::sync::MutexGuard<'_, HashMap<Id, DeviceCaps>> {
        self.inner.caps.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `POST /Sessions/Capabilities`: remembers what the signed-in device can do, so `/Sessions`
    /// can say it takes remote control. The list of devices is bounded by the device rows.
    pub fn set_capabilities(&self, s: &Session, caps: DeviceCaps) {
        self.caps().insert(s.device.id, caps.bounded());
        self.inner.hub.sessions_changed();
    }

    pub(crate) fn live(&self) -> std::sync::MutexGuard<'_, HashMap<Id, NowPlaying>> {
        self.inner.live.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Notes that a stream request (direct play file bytes) was served just now. One atomic
    /// store; segment, subtitle and trickplay routes do not call it.
    pub fn note_stream_activity(&self) {
        self.inner
            .last_stream_ms
            .store(self.now(), std::sync::atomic::Ordering::Relaxed);
    }

    /// True while a video re-encode runs (4K to 1080p on a small CPU needs every core).
    pub fn heavy_transcode_active(&self) -> bool {
        self.inner
            .transcoder
            .as_ref()
            .is_some_and(|t| t.heavy_active())
    }

    /// True while ffmpeg converts anything for a player, a mere change of the container or of the
    /// sound included: it reads ahead as fast as it can.
    pub fn converts_now(&self) -> bool {
        self.inner
            .transcoder
            .as_ref()
            .is_some_and(|t| t.running_jobs() > 0)
    }

    /// True while anyone plays: a live entry was updated within 90 s, a stream request was
    /// served within 60 s, or a video re-encode runs. `now` is Unix ms.
    pub fn someone_playing(&self, now: i64) -> bool {
        if self.heavy_transcode_active() {
            return true;
        }
        let streamed = self
            .inner
            .last_stream_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        (streamed > 0 && now - streamed < STREAM_FRESH_MS)
            || self
                .live()
                .values()
                .any(|p| now - p.updated_at < PLAYING_FRESH_MS)
    }

    /// A player without news: keeps its conversion and its entry in the live table alive. The
    /// position moves on by the clock, as the session list shows it.
    pub fn playing_ping(&self, s: &Session, play_session: &str) {
        self.transcode_ping(s, play_session);
        let now = self.now();
        if let Some(p) = self.live().get_mut(&s.device.id)
            && p.extra.play_session_id.as_deref() == Some(play_session)
        {
            let pos = p.position_at(now, None);
            p.watched_ms = p.watched_after(pos, now);
            (p.position_ms, p.updated_at) = (pos, now);
        }
    }

    /// Records the report in the live table and the event log. Failures here never fail the
    /// player's request.
    pub(crate) fn note_live(
        &self,
        s: &Session,
        report: &ProgressReport,
        extra: &PlayExtra,
        pos: i64,
        now: i64,
        completed: bool,
    ) {
        let key = s.device.id;
        let mut extra = extra.clone();
        extra.method = extra.method.as_deref().and_then(canonical_method);
        let mut watched_ms = 0;
        let mut begins = extra.begins;
        // A page was loaded again or another quality chosen, and the stop of the old session comes
        // after the first report of the new one: the title goes on, nothing stopped.
        if report.kind == ProgressKind::Stop
            && extra.opened_at.is_some()
            && self.live().get(&key).is_some_and(|now_on| {
                now_on.item == report.item
                    && now - now_on.updated_at < LIVE_STALE_MS
                    && now_on.extra.opened_at.is_some()
                    && now_on.extra.play_session_id != extra.play_session_id
            })
        {
            return;
        }
        match report.kind {
            ProgressKind::Stop => {
                let mut live = self.live();
                // The late stop of the last title leaves the one that plays now.
                let this = live.get(&key).is_some_and(|p| p.item == report.item);
                let prev = this.then(|| live.remove(&key)).flatten();
                drop(live);
                if let Some(prev) = prev {
                    watched_ms = prev.watched_after(pos, now);
                    // A stop does not repeat the play method: take it from the session.
                    if extra.method.is_none() {
                        extra.method = prev.extra.method;
                    }
                }
            }
            kind => {
                let mut live = self.live();
                // The same title goes on under a new session (another version or quality).
                if live.get(&key).is_some_and(|prev| {
                    prev.item == report.item
                        && now - prev.updated_at < LIVE_STALE_MS
                        && prev.extra.play_session_id != extra.play_session_id
                }) {
                    begins = false;
                }
                let (started_at, watched) = match live.get(&key) {
                    Some(prev) if prev.item == report.item && kind == ProgressKind::Progress => {
                        (prev.started_at, prev.watched_after(pos, now))
                    }
                    _ => (now, 0),
                };
                live.insert(
                    key,
                    NowPlaying {
                        item: report.item,
                        position_ms: pos,
                        extra: extra.clone(),
                        started_at,
                        updated_at: now,
                        watched_ms: watched,
                    },
                );
            }
        }
        self.inner.hub.sessions_changed();
        let kind = match report.kind {
            ProgressKind::Start => "start",
            ProgressKind::Stop => "stop",
            ProgressKind::Progress if begins => "start",
            ProgressKind::Progress => return,
        };
        // One event per device and kind every 2 s. A play session begins only once anyway: the next
        // film may start right after the last one.
        {
            let mut last = self
                .inner
                .event_last
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if last.len() > 10_000 {
                last.clear();
            }
            if !begins && last.get(&(key, kind)).is_some_and(|t| now - t < 2_000) {
                return;
            }
            last.insert((key, kind), now);
        }
        self.log_play(
            s,
            report.item,
            kind,
            extra.method.as_deref(),
            pos,
            completed,
        );
        // The server's history switch (default on): off writes no new rows.
        if !self.play_history_on() {
            return;
        }
        let title = match self.r().items.by_id(report.item) {
            Ok(Some(row)) => row.title.chars().take(200).collect(),
            _ => String::new(),
        };
        let stop = report.kind == ProgressKind::Stop;
        let _ = self.r().events.insert(PlayEvent {
            id: engine_auth::fresh_id(),
            user_id: s.user.id,
            item_id: report.item,
            kind: kind.to_owned(),
            position_ms: pos,
            method: extra.method.clone().unwrap_or_default(),
            client: s.device.app.chars().take(128).collect(),
            device_name: s.device.name.chars().take(128).collect(),
            at: now,
            watched_ms: if stop { watched_ms } else { 0 },
            completed: stop && completed,
            title,
        });
    }

    /// One activity line for a play start or stop.
    fn log_play(
        &self,
        s: &Session,
        item: Id,
        kind: &str,
        method: Option<&str>,
        pos: i64,
        completed: bool,
    ) {
        let Ok(Some(row)) = self.r().items.by_id(item) else {
            return;
        };
        let audio = matches!(
            row.kind,
            engine_domain::ItemKind::Track | engine_domain::ItemKind::AudioBook
        );
        let (kind_name, verb) = match (kind, audio) {
            ("start", false) => ("VideoPlayback", "is playing"),
            ("start", true) => ("AudioPlayback", "is playing"),
            (_, false) => ("VideoPlaybackStopped", "stopped playing"),
            (_, true) => ("AudioPlaybackStopped", "stopped playing"),
        };
        let name = format!("{} {verb} {}", s.user.name, row.title);
        let overview = format!(
            "{} on {}{}",
            s.device.app,
            s.device.name,
            method.map_or(String::new(), |m| format!(" ({m})"))
        );
        let play = engine_domain::PlayFacts {
            position_ms: pos,
            completed: kind == "stop" && completed,
            client: s.device.app.chars().take(128).collect(),
            device_name: s.device.name.chars().take(128).collect(),
        };
        self.log_activity_with(
            crate::activity::Line {
                kind: kind_name,
                name: &name,
                overview: Some(&overview),
                severity: "info",
                user: Some(s.user.id),
                item: Some(item),
            },
            Some(play),
        );
    }

    /// `GET /Sessions`: an administrator sees every signed-in device, everybody else only their
    /// own (Jellyfin GHSA-4vx8-xhc9-qg6x). `active_within_ms` narrows the list.
    pub fn sessions(&self, s: &Session, active_within_ms: Option<i64>) -> Result<Vec<SessionView>> {
        let now = self.now();
        let since = now - active_within_ms.unwrap_or(ACTIVE_MS).max(0);
        let admin = s.is_admin();
        let names: HashMap<Id, String> = self
            .r()
            .users
            .list()?
            .into_iter()
            .map(|u| (u.id, u.name))
            .collect();
        let mut devices = self.r().devices.list_seen_since(since)?;
        devices.retain(|d| admin || d.user_id == s.user.id);
        devices.sort_by_key(|d| std::cmp::Reverse(d.last_seen_at));
        // Dead sessions: no open socket and idle for a while (a reinstall leaves one behind).
        // Only hidden, never deleted; a connected device stays however quiet it is.
        devices.retain(|d| {
            d.last_seen_at + OFFLINE_IDLE_MS > now || self.inner.hub.device_online(d.id)
        });
        let live = self.live().clone();
        let caps = self.caps().clone();
        let mut out = Vec::with_capacity(devices.len());
        for mut device in devices {
            // A browser tab with a player that listens is there, also while the film is paused and it
            // reports nothing. What the socket said holds instead of what the device once reported.
            let control = self.inner.hub.device_control(device.id);
            if control.is_some() {
                device.last_seen_at = now;
            }
            let now_playing = match live.get(&device.id) {
                Some(np) if np.updated_at + LIVE_STALE_MS > now => {
                    match self.r().items.by_id(np.item)? {
                        Some(row) => {
                            let runtime = crate::library::effective_runtime_ms(
                                self.probed_runtime_ms(&row)?,
                                row.runtime_ms,
                            );
                            let mut np = np.clone();
                            np.position_ms = np.position_at(now, runtime);
                            self.enrich(s, vec![row], false)?.pop().map(|v| (np, v))
                        }
                        None => None,
                    }
                }
                _ => None,
            };
            out.push(SessionView {
                caps: control
                    .map(|commands| {
                        DeviceCaps {
                            // Nothing can be started there from afar: a browser refuses a film with
                            // sound that nobody clicked.
                            playable_media_types: Vec::new(),
                            supported_commands: commands,
                            supports_media_control: true,
                        }
                        .bounded()
                    })
                    .or_else(|| caps.get(&device.id).cloned()),
                online: self.inner.hub.device_online(device.id),
                user_name: names.get(&device.user_id).cloned().unwrap_or_default(),
                device,
                now_playing,
            });
        }
        Ok(out)
    }

    /// Drops the live state of these devices (sign-out, revoke).
    pub(crate) fn forget_devices(&self, ids: &[Id]) {
        {
            let mut live = self.live();
            let mut caps = self.caps();
            for id in ids {
                live.remove(id);
                caps.remove(id);
            }
        }
        // SEC-10: sockets and signed URLs of a revoked device end at once.
        self.inner.hub.close_devices(
            ids,
            engine_hub::Close {
                code: engine_hub::CLOSE_REVOKED,
                reason: "revoked",
            },
        );
        self.inner.plans.drop_devices(ids);
        self.syncplay_devices_gone(ids);
        self.drop_live_streams(ids);
        self.inner.hub.sessions_changed();
    }

    /// Stale live entries go (called by [`Core::sweep`]). `play_event` rows stay for the Replay.
    pub(crate) fn sweep_live(&self, now: i64) {
        self.live()
            .retain(|_, np| np.updated_at + LIVE_STALE_MS > now);
        let mut last = self
            .inner
            .last_prune
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if now - *last > 3600 * 1000 {
            *last = now;
            self.prune_activity(now);
        }
    }

    /// Recent play events, newest first (statistics page).
    pub fn recent_play_events(&self, s: &Session, limit: u32) -> Result<Vec<PlayEvent>> {
        self.require_admin(s)?;
        self.r().events.recent(limit.clamp(1, 1000))
    }
}

impl Core {
    /// What this server is called: the name an administrator typed, else the configured one.
    pub fn server_name(&self) -> String {
        self.settings()
            .get_string(Key::ServerName)
            .ok()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.config().server_name.clone())
    }

    /// What the set-up puts into the field for the name: the name somebody gave the server, else the
    /// one of the computer.
    pub fn suggested_server_name(&self) -> String {
        let now = self.server_name();
        if now != crate::DEFAULT_SERVER_NAME {
            return now;
        }
        let host = crate::called::host();
        host.and_then(|h| crate::called::readable(&h))
            .unwrap_or(now)
    }

    /// Administrators only; logged. One line of 1 to 64 characters. Answers the name as it is kept.
    pub fn set_server_name(&self, s: &Session, name: &str) -> Result<String> {
        self.require_admin(s)?;
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(EngineError::invalid(
                "name",
                "1 to 64 characters in one line",
            ));
        }
        self.settings()
            .set_string(Key::ServerName, name, self.now())?;
        self.audit(s, "server", &("name", name));
        Ok(name.to_owned())
    }

    /// Whether new playbacks are written to the history (`stats.play_history`, default on).
    pub fn play_history_on(&self) -> bool {
        self.settings().get_bool(Key::PlayHistory).unwrap_or(true)
    }

    /// Administrators only; logged.
    pub fn set_play_history(&self, s: &Session, on: bool) -> Result<()> {
        self.require_admin(s)?;
        self.settings().set_bool(Key::PlayHistory, on, self.now())?;
        self.audit(s, "stats", &("play_history", on));
        Ok(())
    }

    /// Administrators only; logged. Deletes every stored playback; returns the number of rows.
    pub fn clear_play_history(&self, s: &Session) -> Result<u32> {
        self.require_admin(s)?;
        self.audit(s, "stats", &"clear play history");
        self.r().events.clear()
    }
}
