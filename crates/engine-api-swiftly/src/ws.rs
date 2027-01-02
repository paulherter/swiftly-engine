//! `GET /swiftly/v1/events`: one socket per client (ARCHITECTURE.md 2.7a, SECURITY.md 2.15).
//!
//! The first client message must be `hello` within 5 s. `changes` are pulled, not pushed:
//! a commit wakes the task, which calls the same `Core::sync` as `GET /sync` and sends that
//! page, so a push always equals the sync answer for the same cursor. State events
//! (`scan_progress`, `sessions`) are sent as they come and dropped when the queue is half
//! full (the next one carries the newer state). Close codes: 4001 no/invalid hello, 4003
//! foreign origin or revoked device, 4008 slow consumer or message flood, 4009 too many
//! sockets, 4410 cursor expired (after a `resync_required` message).

use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, header};
use axum::response::Response;
use engine_core::Session;
use engine_domain::{EngineError, Event, SyncPos};
use engine_hub::{Close, Refused, pump};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::extract::PeerInfo;
use crate::{V1State, map};

pub const CLOSE_AUTH: u16 = 4001;
pub const CLOSE_ORIGIN: u16 = 4003;
pub const CLOSE_SLOW: u16 = 4008;
pub const CLOSE_TOO_MANY: u16 = 4009;
pub const CLOSE_CURSOR: u16 = 4410;

const QUEUE: usize = 64;

/// Sockets that have not said hello yet, counted in total and per peer address (SECURITY.md
/// 2.15): beyond the limits the upgrade is answered with 429.
#[derive(Debug, Default)]
pub struct PreHello {
    inner: std::sync::Mutex<(usize, std::collections::HashMap<String, usize>)>,
}

/// Held while a socket waits for its hello.
pub struct PreHelloGuard {
    owner: std::sync::Arc<PreHello>,
    ip: String,
}

impl PreHello {
    fn enter(
        self: &std::sync::Arc<Self>,
        ip: &str,
        total: usize,
        per_ip: usize,
    ) -> Option<PreHelloGuard> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if g.0 >= total || g.1.get(ip).copied().unwrap_or(0) >= per_ip {
            return None;
        }
        g.0 += 1;
        *g.1.entry(ip.to_owned()).or_insert(0) += 1;
        Some(PreHelloGuard {
            owner: std::sync::Arc::clone(self),
            ip: ip.to_owned(),
        })
    }
}

impl Drop for PreHelloGuard {
    fn drop(&mut self) {
        let mut g = self.owner.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.0 = g.0.saturating_sub(1);
        if let Some(n) = g.1.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                g.1.remove(&self.ip);
            }
        }
    }
}

/// Tunables of the socket (tests shorten them).
#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub hello_timeout: Duration,
    pub stall: Duration,
    pub ping_every: Duration,
    /// Nothing heard from the client for this long: close.
    pub idle_close: Duration,
    /// At most one `sync` pull per socket in this time.
    pub pull_gap: Duration,
    /// The public URL's origin (`SWIFTLY_PUBLISHED_URL`), allowed besides the server's own.
    pub published_origin: Option<String>,
    /// The address set on the page "Remote access", once it was seen working.
    pub live_origin: engine_auth::LiveOrigin,
    /// Sockets waiting for their hello: at most this many in total ...
    pub pre_hello_total: usize,
    /// ... and this many per peer address.
    pub pre_hello_per_ip: usize,
    pub pre_hello: std::sync::Arc<PreHello>,
}

impl Default for LiveConfig {
    fn default() -> Self {
        LiveConfig {
            hello_timeout: Duration::from_secs(5),
            stall: Duration::from_secs(30),
            ping_every: Duration::from_secs(30),
            idle_close: Duration::from_secs(90),
            pull_gap: Duration::from_millis(250),
            published_origin: None,
            live_origin: engine_auth::LiveOrigin::default(),
            pre_hello_total: 64,
            pre_hello_per_ip: 5,
            pre_hello: std::sync::Arc::default(),
        }
    }
}

/// No `Origin` (native apps), the server's own origin or the published origin.
pub(crate) fn origin_ok(headers: &HeaderMap, cfg: &LiveConfig) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let origin = origin.trim_end_matches('/');
    if cfg
        .published_origin
        .as_deref()
        .is_some_and(|p| p.trim_end_matches('/').eq_ignore_ascii_case(origin))
    {
        return true;
    }
    if cfg
        .live_origin
        .get()
        .is_some_and(|o| o.eq_ignore_ascii_case(origin))
    {
        return true;
    }
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|host| {
            origin.eq_ignore_ascii_case(&format!("http://{host}"))
                || origin.eq_ignore_ascii_case(&format!("https://{host}"))
        })
}

#[allow(clippy::too_many_arguments)]
pub async fn events(
    State(st): State<V1State>,
    cfg: Option<Extension<LiveConfig>>,
    reqs: Option<Extension<engine_requests::Requests>>,
    music: Option<Extension<engine_requests::MusicRequests>>,
    notices: Option<Extension<engine_notify::Notices>>,
    PeerInfo(peer): PeerInfo,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let svcs = Services {
        reqs: reqs.map(|Extension(r)| r),
        music: music.map(|Extension(m)| m),
        notices: notices.map(|Extension(n)| n),
    };
    let cfg = cfg.map(|Extension(c)| c).unwrap_or_default();
    let ok = origin_ok(&headers, &cfg);
    let place = peer.place();
    // A browser holds its session in an HttpOnly cookie, so its hello carries no token: the
    // cookie of the (origin-checked) upgrade request stands in for it.
    let cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, v)| *k == engine_api_jellyfin::extract::SESSION_COOKIE && !v.is_empty())
        .map(|(_, v)| v.to_owned());
    let Some(guard) = cfg
        .pre_hello
        .enter(&peer.key, cfg.pre_hello_total, cfg.pre_hello_per_ip)
    else {
        return Response::builder()
            .status(axum::http::StatusCode::TOO_MANY_REQUESTS)
            .header(header::RETRY_AFTER, "5")
            .body(axum::body::Body::empty())
            .unwrap_or_default();
    };
    ws.max_message_size(64 * 1024)
        .max_frame_size(16 * 1024)
        .on_upgrade(move |socket| async move {
            if !ok {
                close_now(socket, CLOSE_ORIGIN, "origin not allowed").await;
            } else {
                run(st, cfg, socket, guard, place, cookie, svcs).await;
            }
        })
}

async fn close_now(mut socket: WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

fn text(v: &Value) -> Message {
    Message::Text(v.to_string().into())
}

fn close_msg(code: u16, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }))
}

struct Hello {
    token: String,
    cursor: Option<SyncPos>,
    bad_cursor: bool,
    topics: Vec<String>,
}

fn parse_hello(raw: &str) -> Option<Hello> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if v.get("type")?.as_str()? != "hello" {
        return None;
    }
    // No token = "the session cookie of the upgrade request" (browsers).
    let token = v
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let (cursor, bad_cursor) = match v.get("cursor").and_then(Value::as_str) {
        None | Some("") => (None, false),
        Some(c) => match map::parse_cursor(c) {
            Some(p) => (Some(p), false),
            None => (None, true),
        },
    };
    let topics = match v.get("topics").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect(),
        None => vec!["changes".into(), "scan".into(), "sessions".into()],
    };
    Some(Hello {
        token,
        cursor,
        bad_cursor,
        topics,
    })
}

/// `{"type":"control","commands":["PlayState",..]}`: what this socket carries out while its player is open;
/// an empty list = nothing any more. `None` = another message.
fn control(raw: &str) -> Option<Option<Vec<String>>> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if v.get("type")?.as_str()? != "control" {
        return None;
    }
    let commands: Vec<String> = v
        .get("commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.as_str().map(str::to_owned))
        .take(64)
        .collect();
    Some((!commands.is_empty()).then_some(commands))
}

/// `{"type":"request","request":{..}}` for a request the person may read (the owner, and everybody
/// with the view-all right); `{"type":"request_removed","id":..}` for one that no longer exists. Anything else (or no request
/// service) sends nothing.
async fn request_message(
    core: &engine_core::Core,
    reqs: Option<&engine_requests::Requests>,
    session: &Session,
    id: engine_domain::Id,
) -> Option<Value> {
    let svc = reqs?.clone();
    let who = engine_requests::Actor {
        id: session.user.id,
        admin: session.user.policy.is_administrator && !session.device.pin_login,
    };
    let (core, session) = (core.clone(), session.clone());
    tokio::task::spawn_blocking(move || {
        match svc.get_within(&who, &session.user.policy, id) {
            Ok(r) => {
                let r = crate::requests::request_json_for(&core, &session, &svc, &who, &r);
                Some(json!({"type": "request", "request": r}))
            }
            // Gone for everybody, not only out of this person's sight.
            Err(EngineError::NotFound) => {
                let all = engine_requests::Actor { admin: true, ..who };
                matches!(svc.get(&all, id), Err(EngineError::NotFound))
                    .then(|| json!({"type": "request_removed", "id": id.to_string()}))
            }
            Err(_) => None,
        }
    })
    .await
    .ok()?
}

/// `{"type":"delete_request","id":..,"state":..}` for an entry of `/requests/deletions` the person may read, else nothing.
async fn delete_request_message(
    core: &engine_core::Core,
    reqs: Option<&engine_requests::Requests>,
    session: &Session,
    id: engine_domain::Id,
) -> Option<Value> {
    let svc = reqs?.clone();
    let who = engine_requests::Actor {
        id: session.user.id,
        admin: session.user.policy.is_administrator && !session.device.pin_login,
    };
    let (core, session) = (core.clone(), session.clone());
    tokio::task::spawn_blocking(move || {
        crate::delete_requests::message(&core, &svc, &session, &who, id)
    })
    .await
    .ok()?
}

/// `{"type":"music_request","request":{..}}` for a music request the person may read, with the text
/// they may see; `request_removed` for one that no longer exists, as with films. Anything else (or
/// music switched off) sends nothing.
async fn music_request_message(
    music: Option<&engine_requests::MusicRequests>,
    session: &Session,
    id: engine_domain::Id,
) -> Option<Value> {
    let svc = music?.clone();
    let who = engine_requests::Actor {
        id: session.user.id,
        admin: session.user.policy.is_administrator && !session.device.pin_login,
    };
    tokio::task::spawn_blocking(move || match svc.get(&who, id) {
        Ok(r) => {
            let r = crate::music_requests::request_json(&svc, &who, &r);
            Some(json!({"type": "music_request", "request": r}))
        }
        // Gone for everybody, not only out of this person's sight.
        Err(EngineError::NotFound) => {
            let all = engine_requests::Actor { admin: true, ..who };
            (svc.enabled() && matches!(svc.get(&all, id), Err(EngineError::NotFound)))
                .then(|| json!({"type": "request_removed", "id": id.to_string()}))
        }
        Err(_) => None,
    })
    .await
    .ok()?
}

/// The services a socket asks besides the core.
struct Services {
    reqs: Option<engine_requests::Requests>,
    music: Option<engine_requests::MusicRequests>,
    notices: Option<engine_notify::Notices>,
}

/// May the person know of this notice right now?
async fn may_show(
    notices: Option<&engine_notify::Notices>,
    user: engine_domain::Id,
    id: i64,
) -> bool {
    let Some(n) = notices.cloned() else {
        return false;
    };
    tokio::task::spawn_blocking(move || n.shows(user, id))
        .await
        .unwrap_or(false)
}

/// `{"type":"ack","id":N}`: the open app has the notice, so the relay need not bring it to the phone.
async fn ack_notice(notices: Option<&engine_notify::Notices>, session: &Session, ids: Vec<i64>) {
    let Some(n) = notices.cloned() else { return };
    let session = session.device.id;
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(d) = n.device_for_session(session)? {
            n.ack_read(d.id, &ids)?;
        }
        Ok::<_, EngineError>(())
    })
    .await;
}

async fn run(
    st: V1State,
    cfg: LiveConfig,
    mut socket: WebSocket,
    guard: PreHelloGuard,
    place: engine_core::Place,
    cookie: Option<String>,
    Services {
        reqs,
        music,
        notices,
    }: Services,
) {
    // 1. hello within the timeout, else 4001 and nothing was sent before.
    let first = tokio::time::timeout(cfg.hello_timeout, socket.recv()).await;
    let hello = match first {
        Ok(Some(Ok(Message::Text(t)))) => parse_hello(t.as_str()),
        _ => None,
    };
    drop(guard);
    let Some(hello) = hello else {
        return close_now(socket, CLOSE_AUTH, "hello required").await;
    };
    let core = st.core.clone();
    let token = if hello.token.is_empty() {
        cookie.unwrap_or_default()
    } else {
        hello.token.clone()
    };
    let session = tokio::task::spawn_blocking(move || core.authenticate(&token, None))
        .await
        .ok()
        .and_then(Result::ok);
    let Some(session) = session else {
        return close_now(socket, CLOSE_AUTH, "invalid token").await;
    };
    // Remote access, device rules and hours hold for tokens issued before they were set, too.
    if st.core.authorize_request(&session, place).is_err() {
        return close_now(socket, CLOSE_AUTH, "not allowed").await;
    }
    let (core, s1) = (st.core.clone(), session.clone());
    let registered = tokio::task::spawn_blocking(move || core.register_socket(&s1))
        .await
        .unwrap_or(Err(Refused::Revoked));
    let mut slot = match registered {
        Ok(s) => s,
        Err(Refused::PerUser | Refused::Global) => {
            return close_now(socket, CLOSE_TOO_MANY, "too many sockets").await;
        }
        Err(Refused::Revoked) => return close_now(socket, CLOSE_ORIGIN, "revoked").await,
    };

    // 2. the start cursor and the welcome.
    let topics = hello.topics;
    let want = |t: &str| topics.iter().any(|x| x == t);
    let admin = session.user.policy.is_administrator && !session.device.pin_login;
    // Until this socket closes the engine keeps the percent of a running download fresh.
    let _watching = reqs
        .as_ref()
        .filter(|_| want("requests"))
        .map(engine_requests::Requests::watch);
    let mut cursor = hello.cursor;
    let core = st.core.clone();
    let s2 = session.clone();
    let head = tokio::task::spawn_blocking(move || core.sync_head(&s2))
        .await
        .ok()
        .and_then(Result::ok);
    if cursor.is_none()
        && !hello.bad_cursor
        && let Some(h) = head
    {
        cursor = Some(h);
    }
    let (sink, mut stream) = {
        let (a, b) = socket.split();
        (a, b)
    };
    let (tx, mut rx) = mpsc::channel::<Message>(QUEUE);
    let stall = cfg.stall;
    let writer = tokio::spawn(async move {
        let mut sink = sink;
        pump(&mut rx, &mut sink, stall).await
    });
    let welcome = json!({
        "type": "welcome",
        "serverId": st.core.server_id().to_string(),
        "apiVersion": "1",
        "cursor": cursor.map(map::cursor_to_string),
    });
    let _ = tx.try_send(text(&welcome));
    if hello.bad_cursor {
        let _ = tx.try_send(text(&json!({"type": "resync_required"})));
        let _ = tx.try_send(close_msg(CLOSE_CURSOR, "cursor expired"));
        drop(tx);
        let _ = writer.await;
        return;
    }

    // 3. the live loop.
    let mut direct = slot.take_direct();
    let mut events = st.core.hub().subscribe();
    let mut wake = st.core.hub().wake();
    let closed = slot.closed();
    tokio::pin!(closed);
    let mut ping = tokio::time::interval(cfg.ping_every);
    ping.reset();
    let mut last_rx = tokio::time::Instant::now();
    let mut rate = (tokio::time::Instant::now(), 0u32);
    let mut last_pull = tokio::time::Instant::now() - cfg.pull_gap;
    // A pull is due at start (reconnect with an old cursor) and after every wake.
    let mut pull_due = want("changes");
    let mut scan_state_sent = false;
    let mut told = crate::notices::Told::default();
    let end: Option<Close> = 'main: loop {
        if pull_due && tx.capacity() > QUEUE / 2 {
            let gap = cfg.pull_gap.saturating_sub(last_pull.elapsed());
            if !gap.is_zero() {
                tokio::time::sleep(gap).await;
            }
            last_pull = tokio::time::Instant::now();
            pull_due = false;
            if let Some(c) = cursor {
                let (core, s) = (st.core.clone(), session.clone());
                let r = tokio::task::spawn_blocking(move || core.sync(&s, Some(c), 500)).await;
                match r {
                    Ok(Ok(b)) => {
                        if !b.changes.is_empty() || b.next != c {
                            let page = json!({
                                "type": "changes",
                                "changes": b.changes.iter().filter_map(map::change).collect::<Vec<_>>(),
                                "cursor": map::cursor_to_string(b.next),
                                "hasMore": b.has_more,
                            });
                            cursor = Some(b.next);
                            if tx.try_send(text(&page)).is_err() {
                                break 'main Some(Close {
                                    code: CLOSE_SLOW,
                                    reason: "slow consumer",
                                });
                            }
                        }
                        pull_due = b.has_more;
                    }
                    Ok(Err(EngineError::CursorExpired)) => {
                        let _ = tx.try_send(text(&json!({"type": "resync_required"})));
                        break 'main Some(Close {
                            code: CLOSE_CURSOR,
                            reason: "cursor expired",
                        });
                    }
                    _ => {}
                }
            }
            continue;
        }
        if !scan_state_sent && want("sessions") {
            scan_state_sent = true;
            push_sessions(&st, &session, &tx).await;
        }
        let direct_next = async {
            match direct.as_mut() {
                Some(r) => match r.recv().await {
                    Some(d) => d,
                    None => std::future::pending().await,
                },
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            c = &mut closed => break 'main Some(c),
            d = direct_next => {
                let m = json!({"type": "remote", "messageType": d.kind, "data": d.data});
                if tx.try_send(text(&m)).is_err() {
                    break 'main Some(Close { code: CLOSE_SLOW, reason: "slow consumer" });
                }
            }
            _ = tx.closed() => break 'main None,
            _ = wake.changed(), if want("changes") => { pull_due = true; }
            ev = events.recv() => match ev {
                Ok(e) => {
                    if tx.capacity() <= QUEUE / 2 { continue; }
                    match e {
                        Event::ScanProgress { library, state, searchable }
                            if want("scan") && session.user.policy.can_see_library(library) => {
                            let m = json!({"type": "scan_progress", "libraryId": library.to_string(),
                                "state": serde_json::to_value(state).unwrap_or(Value::Null), "searchable": searchable});
                            let _ = tx.try_send(text(&m));
                        }
                        Event::NoticeAdded { user, notice } if want("notices") && user == session.user.id => {
                            if may_show(notices.as_ref(), user, notice).await {
                                let m = json!({"type": "notice_added", "id": notice});
                                if tx.try_send(text(&m)).is_ok() {
                                    told.add(notice);
                                }
                            }
                        }
                        Event::RequestChanged { request } if want("requests") => {
                            if let Some(m) = request_message(&st.core, reqs.as_ref(), &session, request).await {
                                let _ = tx.try_send(text(&m));
                            }
                        }
                        Event::DeleteAskChanged { ask } if want("requests") => {
                            if let Some(m) = delete_request_message(&st.core, reqs.as_ref(), &session, ask).await {
                                let _ = tx.try_send(text(&m));
                            }
                        }
                        Event::MusicRequestChanged { request } if want("requests") => {
                            if let Some(m) = music_request_message(music.as_ref(), &session, request).await {
                                let _ = tx.try_send(text(&m));
                            }
                        }
                        Event::SessionsChanged if want("sessions") => push_sessions(&st, &session, &tx).await,
                        Event::JobProgress { job, done, total, .. } if want("jobs") && admin => {
                            let m = json!({"type": "job_progress", "jobId": job.to_string(), "done": done, "total": total});
                            let _ = tx.try_send(text(&m));
                        }
                        _ => {}
                    }
                }
                // Missed events: the state events are re-read, changes come from the cursor.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    pull_due = want("changes");
                    if want("sessions") { push_sessions(&st, &session, &tx).await; }
                }
                Err(_) => break 'main None,
            },
            m = stream.next() => match m {
                Some(Ok(msg)) => {
                    last_rx = tokio::time::Instant::now();
                    if rate.0.elapsed() >= Duration::from_secs(1) { rate = (last_rx, 0); }
                    rate.1 += 1;
                    if rate.1 > 10 { break 'main Some(Close { code: CLOSE_SLOW, reason: "too many messages" }); }
                    match msg {
                        Message::Close(_) => break 'main None,
                        Message::Text(t)
                            if serde_json::from_str::<Value>(t.as_str()).ok()
                                .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned)).as_deref() == Some("ping") => {
                                let _ = tx.try_send(text(&json!({"type": "pong"})));
                            }
                        Message::Text(t) => {
                            if let Some(commands) = control(t.as_str()) {
                                slot.set_control(commands);
                            } else if let Some(id) = crate::notices::ack_id(t.as_str()) {
                                ack_notice(notices.as_ref(), &session, told.confirmed(id)).await;
                            }
                        }
                        _ => {}
                    }
                }
                _ => break 'main None,
            },
            _ = ping.tick() => {
                if last_rx.elapsed() >= cfg.idle_close {
                    break 'main Some(Close { code: CLOSE_SLOW, reason: "no pong" });
                }
                let _ = tx.try_send(text(&json!({"type": "ping"})));
            }
        }
    };
    let we_close = end.is_some();
    if let Some(c) = end {
        let _ = tx.try_send(close_msg(c.code, c.reason));
    }
    drop(tx);
    // The writer sends the close frame (or ends at once when it stalls).
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    if we_close {
        // Closing handshake: read what the client still sends until its close (at most 1 s).
        // Dropping the socket with unread bytes makes the kernel answer with a reset, and the
        // client then never sees our close code.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while let Some(Ok(m)) = stream.next().await {
                if matches!(m, Message::Close(_)) {
                    break;
                }
            }
        })
        .await;
    }
    drop(slot);
    // Without another socket the device keeps its seat in a SyncPlay group for a while.
    let (core, device) = (st.core.clone(), session.device.id);
    let _ = tokio::task::spawn_blocking(move || core.syncplay_socket_closed(device)).await;
}

/// The caller's view of `/Sessions`, as `sessions` (administrators see every device).
async fn push_sessions(st: &V1State, s: &Session, tx: &mpsc::Sender<Message>) {
    let (core, s2) = (st.core.clone(), s.clone());
    let list = tokio::task::spawn_blocking(move || core.sessions(&s2, None))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let sessions: Vec<Value> = list
        .iter()
        .map(|v| {
            // `id` is what `/sessions/{id}/...` takes; `own` tells an administrator, who sees all
            // devices, which are theirs; `current` is the caller itself.
            let mut o = json!({
                "id": v.device.id.to_string(),
                "own": v.device.user_id == s.user.id,
                "current": v.device.id == s.device.id,
                "controllable": v.online && v.caps.as_ref().is_some_and(|c| c.supports_media_control),
                "takesPlay": v.caps.as_ref().is_some_and(|c| c.playable_media_types.iter().any(|t| t == "Video")),
                "deviceName": v.device.name, "app": v.device.app, "userName": v.user_name,
                "lastSeenAt": v.device.last_seen_at,
            });
            if let Some((np, view)) = &v.now_playing {
                let item = map::item_view(view);
                o["nowPlaying"] = json!({
                    "itemId": view.row.id.to_string(), "positionMs": np.position_ms,
                    "startedAt": np.started_at, "paused": np.extra.paused,
                    "kind": item.kind, "title": item.title,
                });
                for (key, value) in [
                    ("runtimeMs", item.runtime_ms),
                    ("seasonNumber", item.season_number.map(i64::from)),
                    ("episodeNumber", item.episode_number.map(i64::from)),
                ] {
                    if let Some(value) = value {
                        o["nowPlaying"][key] = json!(value);
                    }
                }
            }
            o
        })
        .collect();
    let _ = tx.try_send(text(&json!({"type": "sessions", "sessions": sessions})));
}
