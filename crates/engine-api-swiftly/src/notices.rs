//! The inbox of the signed-in person: `/me/notices*`, `/me/notice-settings`,
//! `/me/devices*` and the notice stream for the apps. Thin mapping over `engine_notify::Notices`.
//! Only the person's own rows are reachable; a foreign id is 404. Texts are keys plus arguments,
//! and the same in words (`text`).
//!
//! An app that is closed or in the background has no session at hand: the reading routes, the
//! receipt and `/me/devices/self` also take the device token of `POST /me/devices`. Every other
//! route refuses it (401).
//!
//! `GET /me/notices/stream` is a WebSocket for an app on the home network (Apple Local Push or a
//! long-poll on Android). It is signed in with a device token (`Authorization: Bearer <token>`,
//! from `POST /me/devices`), sends every notice newer than `?after=` oldest first, then each new
//! one as it is written, and a `heartbeat` every 30 s. A client that reconnects with the last
//! id it saw loses nothing, not even a notice that was hidden when it read past it.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Extension, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_domain::notice::{Notice, NoticeDevice, NoticePref};
use engine_domain::{EngineError, Event, Id, NotifyEvent};
use engine_notify::{
    Batch, Lang, NewDevice, NoticeAbout, Notices, RelayState, check_relay_url, words,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::error::ApiError;
use crate::extract::{Authed, PeerInfo, V1Json, V1Path, V1Query};
use crate::ws::{LiveConfig, origin_ok};
use crate::{Entry, V1State, blocking};

type Svc = Option<Extension<Notices>>;
type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    use axum::routing::{get, post, put};
    let small = DefaultBodyLimit::max(16 * 1024);
    vec![
        ("/me/notices", &["GET"], get(list)),
        ("/me/notices/read", &["POST"], post(read).layer(small)),
        ("/me/notices/remove", &["POST"], post(remove).layer(small)),
        ("/me/notices/unread-count", &["GET"], get(unread)),
        ("/me/notices/stream", &["GET"], get(stream)),
        (
            "/me/notice-settings",
            &["GET", "PUT"],
            get(settings).put(set_settings).layer(small),
        ),
        (
            "/me/devices",
            &["GET", "POST"],
            get(devices).post(add_device).layer(small),
        ),
        (
            "/me/devices/{id}",
            &["PUT", "DELETE"],
            put(change_device).delete(remove_device).layer(small),
        ),
        ("/me/devices/self", &["GET"], get(own_device)),
        ("/me/notices/ack", &["POST"], post(ack).layer(small)),
        ("/me/notices/test", &["POST"], post(test).layer(small)),
        (
            "/admin/notice-relay",
            &["GET", "PUT"],
            get(relay).put(set_relay).layer(small),
        ),
    ]
}

fn svc(s: Svc) -> Result<Notices, ApiError> {
    s.map(|Extension(s)| s)
        .ok_or(ApiError(EngineError::NotFound))
}

async fn blk<T: Send + 'static>(
    s: &Notices,
    f: impl FnOnce(&Notices) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let s = s.clone();
    tokio::task::spawn_blocking(move || f(&s))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

/// Who asks: a session, or an app installation with its device token.
struct Caller {
    user: Id,
    /// The installation: named by its token, or the one that registered with this sign-in.
    device: Option<NoticeDevice>,
    /// The language of the words: the installation's own, else the request's, else German.
    lang: Lang,
}

impl FromRequestParts<V1State> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &V1State) -> Result<Self, ApiError> {
        let lang = if crate::discover::wants_german(&parts.headers) {
            Lang::De
        } else {
            Lang::En
        };
        let notices = parts.extensions.get::<Notices>().cloned();
        if let (Some(s), Some(token)) = (&notices, bearer(&parts.headers))
            && let Some(d) = blk(s, move |s| s.device_for_token(&token)).await?
        {
            let PeerInfo(peer) = PeerInfo::from_request_parts(parts, st)
                .await
                .unwrap_or_else(|e| match e {});
            // The receipt of what already came is no use of the server.
            let any_hour = parts.uri.path().ends_with("/ack");
            let (user, place) = (d.user_id, peer.place());
            blocking(&st.core, move |c| c.authorize_person(user, place, any_hour)).await?;
            let lang = d.lang.as_deref().map_or(lang, Lang::of);
            return Ok(Caller {
                user,
                device: Some(d),
                lang,
            });
        }
        let a = Authed::from_request_parts(parts, st).await?;
        let session = a.session.device.id;
        let device = match &notices {
            Some(s) => blk(s, move |s| s.device_for_session(session)).await?,
            None => None,
        };
        let lang = device
            .as_ref()
            .and_then(|d| d.lang.as_deref())
            .map_or(lang, Lang::of);
        Ok(Caller {
            user: a.session.user.id,
            device,
            lang,
        })
    }
}

fn alert_of(prefs: &[NoticePref], n: &Notice) -> bool {
    n.event == NotifyEvent::Test
        || prefs
            .iter()
            .find(|p| p.event == n.event)
            .is_some_and(|p| p.alert)
}

/// `pictureUrl`: music that is not here, by the engine's own routes (204: no picture).
fn about_json(a: &NoticeAbout) -> Value {
    let picture = match (a.kind, &a.mbid) {
        ("album", Some(m)) => Some(format!("/swiftly/v1/music/cover/release-group/{m}")),
        ("artist", Some(m)) => Some(format!("/swiftly/v1/music/artist-picture/{m}")),
        _ => None,
    };
    json!({
        "kind": a.kind,
        "itemId": a.item.map(|i| i.to_string()),
        "imageTag": a.tag,
        "tmdbId": a.tmdb_id,
        "mbid": a.mbid,
        "poster": a.poster,
        "pictureUrl": picture,
    })
}

/// One notice on the wire. `alert` tells the app whether to raise a local notification.
fn notice_json(n: &Notice, about: Option<&NoticeAbout>, prefs: &[NoticePref], lang: Lang) -> Value {
    let w = words(n.event, &n.args, lang);
    // Only of a film or a show: older apps open it as one.
    let here = about.filter(|a| matches!(a.kind, "movie" | "series"));
    let here = here.filter(|_| n.event == NotifyEvent::RequestAvailable);
    let item = n.item_id.or_else(|| here?.item);
    let deleting = n.event.is_delete_request();
    json!({
        "id": n.id,
        "event": n.event.as_str(),
        "titleKey": n.title_key,
        "args": n.args,
        "text": {"title": w.title, "sub": w.sub},
        "itemId": item.map(|i| i.to_string()),
        "about": about.map(about_json),
        // Older apps open a `requestId` as a request to load something.
        "requestId": n.request_id.filter(|_| !deleting).map(|i| i.to_string()),
        "deleteRequestId": n.request_id.filter(|_| deleting).map(|i| i.to_string()),
        "issueId": n.issue_id.map(|i| i.to_string()),
        "createdAt": n.created_at,
        "readAt": n.read_at,
        "alert": alert_of(prefs, n),
    })
}

fn pref_json(p: &NoticePref) -> Value {
    json!({"event": p.event.as_str(), "inbox": p.inbox, "alert": p.alert})
}

fn device_json(d: &NoticeDevice) -> Value {
    json!({
        "id": d.id.to_string(), "platform": d.platform, "app": d.app, "name": d.name,
        "createdAt": d.created_at, "lastSeenAt": d.last_seen_at, "lang": d.lang,
        "push": d.push.is_some(),
        "deliveredUpto": (d.delivered_upto > 0).then_some(d.delivered_upto),
        "deliveredAt": d.delivered_at,
    })
}

/// A device for the app that runs on it: with what it needs for encrypted pushes.
fn own_device_json(s: &Notices, d: &NoticeDevice) -> Value {
    let mut v = device_json(d);
    v["enginePub"] = json!(s.relay().map(|r| r.notice_key()));
    // `null` while the administrator has the relay switched off.
    v["relayEngineId"] = json!(s.relay().and_then(|r| r.engine_id()));
    v
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    after: Option<i64>,
    limit: Option<u32>,
}

/// What is newer than `after`, oldest first. An installation also gets what was hidden when it read
/// past it. Hidden rows do not shorten the answer.
fn newer(
    s: &Notices,
    device: Option<Id>,
    user: Id,
    after: i64,
    limit: u32,
) -> engine_domain::Result<Vec<Notice>> {
    let (mut rows, mut at) = (Vec::new(), after);
    loop {
        let skip = rows.iter().map(|n: &Notice| n.id).collect();
        let next = s.next_for(device, user, at, PAGE, &skip)?;
        rows.extend(next.rows);
        at = next.upto;
        if !next.more || rows.len() >= limit as usize {
            rows.truncate(limit as usize);
            return Ok(rows);
        }
    }
}

/// What an installation reads here it has: the relay need not bring it any more.
async fn list(a: Caller, s: Svc, V1Query(q): V1Query<ListQuery>) -> Out {
    let s = svc(s)?;
    let (user, lang, device) = (a.user, a.lang, a.device.map(|d| d.id));
    let (rows, about, prefs, unread) = blk(&s, move |s| {
        let limit = q.limit.unwrap_or(50).clamp(1, 200);
        let rows = match q.after {
            None => {
                let rows = s.list(user, None, limit)?;
                // The app takes the newest as its cursor.
                if let (Some(d), Some(n)) = (device, rows.first()) {
                    // The list counts more than this note; the stream makes it again.
                    let _ = s.passed(d, user, n.id);
                }
                rows
            }
            Some(after) => newer(s, device, user, after, limit)?,
        };
        if let Some(d) = device.filter(|_| !rows.is_empty()) {
            // The list counts more than its receipt.
            let _ = s.ack_read(d, &rows.iter().map(|n| n.id).collect::<Vec<_>>());
        }
        let about = s.about(user, &rows);
        Ok::<_, EngineError>((rows, about, s.settings(user)?, s.unread_count(user)?))
    })
    .await?;
    // Never back: a notice that was hidden before comes with its old id.
    let cursor = rows.iter().map(|n| n.id).max().max(q.after);
    Ok(Json(json!({
        "notices": rows.iter().zip(&about).map(|(n, a)| notice_json(n, a.as_ref(), &prefs, lang)).collect::<Vec<_>>(),
        "unread": unread,
        "cursor": cursor,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadBody {
    #[serde(default)]
    ids: Vec<i64>,
    #[serde(default)]
    all: bool,
}

async fn read(a: Caller, s: Svc, V1Json(b): V1Json<ReadBody>) -> Out {
    let s = svc(s)?;
    let user = a.user;
    if !b.all && b.ids.is_empty() {
        return Err(ApiError(EngineError::invalid("ids", "name ids or set all")));
    }
    if b.ids.len() > 500 {
        return Err(ApiError(EngineError::invalid("ids", "at most 500 ids")));
    }
    let unread = blk(&s, move |s| {
        if b.all {
            s.read_all(user)?;
        } else {
            s.read(user, &b.ids)?;
        }
        s.unread_count(user)
    })
    .await?;
    Ok(Json(json!({"unread": unread})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoveBody {
    #[serde(default)]
    ids: Vec<i64>,
    #[serde(default)]
    all: bool,
    /// With `all`: the newest id the person has in front of them.
    #[serde(default)]
    upto: Option<i64>,
}

/// Takes notices out of the person's list, on every device and for good.
async fn remove(a: Authed, s: Svc, V1Json(b): V1Json<RemoveBody>) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    if !b.all && b.ids.is_empty() {
        return Err(ApiError(EngineError::invalid("ids", "name ids or set all")));
    }
    if b.ids.len() > 500 {
        return Err(ApiError(EngineError::invalid("ids", "at most 500 ids")));
    }
    let unread = blk(&s, move |s| {
        if b.all {
            s.remove_all(user, b.upto)?;
        } else {
            s.remove(user, &b.ids)?;
        }
        s.unread_count(user)
    })
    .await?;
    Ok(Json(json!({"unread": unread})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AckBody {
    id: i64,
}

/// "This notice is on the phone": from the part of the app that shows a pushed notice. Only that one,
/// an older one may still be on its way.
async fn ack(a: Caller, s: Svc, V1Json(b): V1Json<AckBody>) -> Out {
    let s = svc(s)?;
    let Some(d) = a.device else {
        return Err(ApiError(EngineError::NotFound));
    };
    blk(&s, move |s| s.ack(d.id, b.id)).await?;
    Ok(Json(json!({"ok": true})))
}

/// A test notice to the person's own apps, the way every other one goes.
async fn test(a: Authed, s: Svc) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let (n, prefs) = blk(&s, move |s| Ok((s.send_test(user)?, s.settings(user)?))).await?;
    Ok(Json(json!({"id": n.id, "alert": alert_of(&prefs, &n)})))
}

async fn unread(a: Authed, s: Svc) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let n = blk(&s, move |s| s.unread_count(user)).await?;
    Ok(Json(json!({"unread": n})))
}

async fn settings(a: Authed, s: Svc) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let p = blk(&s, move |s| s.settings(user)).await?;
    Ok(Json(
        json!({"events": p.iter().map(pref_json).collect::<Vec<_>>()}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrefIn {
    event: String,
    inbox: Option<bool>,
    alert: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingsBody {
    events: Vec<PrefIn>,
}

async fn set_settings(a: Authed, s: Svc, V1Json(b): V1Json<SettingsBody>) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let changes: Vec<_> = b
        .events
        .into_iter()
        .map(|p| (p.event, p.inbox, p.alert))
        .collect();
    let p = blk(&s, move |s| s.set_settings(user, &changes)).await?;
    Ok(Json(
        json!({"events": p.iter().map(pref_json).collect::<Vec<_>>()}),
    ))
}

async fn devices(a: Authed, s: Svc) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let d = blk(&s, move |s| s.devices(user)).await?;
    Ok(Json(
        json!({"devices": d.iter().map(device_json).collect::<Vec<_>>()}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeviceBody {
    platform: String,
    app: String,
    name: String,
    lang: Option<String>,
}

/// The token comes back once; only its hash is stored.
async fn add_device(a: Authed, s: Svc, V1Json(b): V1Json<DeviceBody>) -> Out {
    let s = svc(s)?;
    // Nobody signs an API key out, so nothing would ever end its notices.
    if a.session.is_api_key() {
        return Err(ApiError(EngineError::Forbidden));
    }
    let user = a.session.user.id;
    let new = NewDevice {
        platform: b.platform,
        app: b.app,
        name: b.name,
        lang: b.lang,
        session: Some(a.session.device.id),
    };
    let (d, token) = blk(&s, move |s| s.register_device(user, &new)).await?;
    let mut v = own_device_json(&s, &d);
    v["token"] = json!(token);
    Ok(Json(v))
}

/// The installation that asks: whether its pushes still work (`push`), and whether the engine is
/// still the one it pinned (`enginePub`).
async fn own_device(a: Caller, s: Svc) -> Out {
    let s = svc(s)?;
    let d = a.device.ok_or(ApiError(EngineError::NotFound))?;
    Ok(Json(own_device_json(&s, &d)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApnsBody {
    /// The relay's handle for this phone; never the Apple token itself.
    device: String,
    #[serde(rename = "pub")]
    key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangeBody {
    lang: Option<String>,
    /// Missing = as it is, `null` = no more pushes.
    #[serde(default, deserialize_with = "given")]
    apns: Option<Option<ApnsBody>>,
}

fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<ApnsBody>>, D::Error> {
    Option::<ApnsBody>::deserialize(d).map(Some)
}

async fn change_device(
    a: Authed,
    s: Svc,
    V1Path(RawId(id)): V1Path<RawId>,
    V1Json(b): V1Json<ChangeBody>,
) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let id = id
        .parse::<Id>()
        .map_err(|_| ApiError(EngineError::NotFound))?;
    let d = blk(&s, move |s| {
        if let Some(lang) = &b.lang {
            s.set_device_lang(user, id, lang)?;
        }
        if let Some(apns) = &b.apns {
            let push = apns.as_ref().map(|p| (p.device.as_str(), p.key.as_str()));
            s.set_device_push(user, id, push)?;
        }
        s.devices(user)?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or(EngineError::NotFound)
    })
    .await?;
    Ok(Json(own_device_json(&s, &d)))
}

#[derive(Deserialize)]
struct RawId(String);

async fn remove_device(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let s = svc(s)?;
    let user = a.session.user.id;
    let id = id
        .parse::<Id>()
        .map_err(|_| ApiError(EngineError::NotFound))?;
    blk(&s, move |s| s.delete_device(user, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

// ---- the relay switch (administrators) ----

fn relay_json(on: bool, url: &str, s: &Notices) -> Value {
    let state = s.relay().map(|r| r.state());
    json!({
        "enabled": on,
        "url": if url.is_empty() { engine_notify::DEFAULT_RELAY_URL } else { url },
        "state": match state {
            _ if !on => "off",
            None | Some(RelayState::Unused) => "unused",
            Some(RelayState::Ok) => "ok",
            Some(RelayState::Unreachable) => "unreachable",
            Some(RelayState::WrongClock(_)) => "wrong_clock",
            Some(RelayState::Blocked) => "blocked",
        },
        "clockOffSeconds": match state {
            Some(RelayState::WrongClock(s)) => Some(s),
            _ => None,
        },
    })
}

async fn relay(State(st): State<V1State>, a: Authed, s: Svc) -> Out {
    let who = a.session;
    let (on, url) = blocking(&st.core, move |c| {
        c.require_admin(&who)?;
        c.notice_relay()
    })
    .await?;
    Ok(Json(relay_json(on, &url, &svc(s)?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayBody {
    enabled: Option<bool>,
    /// Empty = Swiftly's own relay.
    url: Option<String>,
}

async fn set_relay(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    V1Json(b): V1Json<RelayBody>,
) -> Out {
    let who = a.session;
    let (on, url) = blocking(&st.core, move |c| {
        c.require_admin(&who)?;
        let url = match b.url.as_deref().map(str::trim) {
            Some("") => Some(String::new()),
            Some(u) => Some(check_relay_url(u).map_err(|e| EngineError::invalid("url", e))?),
            None => None,
        };
        c.set_notice_relay(&who, b.enabled, url.as_deref())?;
        c.notice_relay()
    })
    .await?;
    let s = svc(s)?;
    blk(&s, |s| {
        if let Some(r) = s.relay() {
            r.settings_changed();
        }
        Ok(())
    })
    .await?;
    Ok(Json(relay_json(on, &url, &s)))
}

// ---- the stream ----

pub const CLOSE_REVOKED: u16 = 4003;
/// Notices sent per catch-up round.
const PAGE: u32 = 100;

#[derive(Deserialize, Default)]
struct StreamQuery {
    after: Option<i64>,
}

fn bearer(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = v.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !rest.trim().is_empty())
        .then(|| rest.trim().to_owned())
}

async fn stream(
    State(st): State<V1State>,
    s: Svc,
    cfg: Option<Extension<LiveConfig>>,
    PeerInfo(peer): PeerInfo,
    headers: HeaderMap,
    V1Query(q): V1Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let cfg = cfg.map(|Extension(c)| c).unwrap_or_default();
    if !origin_ok(&headers, &cfg) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(token) = bearer(&headers) else {
        return ApiError(EngineError::Unauthenticated).into_response();
    };
    let s = match svc(s) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let s2 = s.clone();
    // Not readable is another answer than 401: that one tells the app to register again.
    let dev = match blk(&s2, move |s| s.device_for_token(&token)).await {
        Ok(Some(d)) => d,
        Ok(None) => return ApiError(EngineError::Unauthenticated).into_response(),
        Err(e) => return e.into_response(),
    };
    // Outside the hours the stream may open; it is silent then.
    let (user, place) = (dev.user_id, peer.place());
    if let Err(e) = blocking(&st.core, move |c| c.authorize_person(user, place, true)).await {
        return e.into_response();
    }
    let to = Listener {
        s,
        core: st.core.clone(),
        lang: dev.lang.as_deref().map_or(Lang::De, Lang::of),
        dev,
        place,
        stall: cfg.stall,
    };
    ws.max_message_size(4 * 1024)
        .on_upgrade(move |socket| run(socket, to, q.after, cfg.ping_every))
}

/// The id of `{"type":"ack","id":N}`, on this stream and on the events socket.
pub(crate) fn ack_id(raw: &str) -> Option<i64> {
    let v: Value = serde_json::from_str(raw).ok()?;
    (v["type"] == "ack").then(|| v["id"].as_i64()).flatten()
}

fn text(v: &Value) -> Message {
    Message::Text(v.to_string().into())
}

async fn send(socket: &mut WebSocket, v: &Value, stall: Duration) -> bool {
    matches!(
        tokio::time::timeout(stall, socket.send(text(v))).await,
        Ok(Ok(()))
    )
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// The installation at the other end of a stream.
#[derive(Clone)]
struct Listener {
    s: Notices,
    core: engine_core::Core,
    dev: NoticeDevice,
    lang: Lang,
    /// Where it came from.
    place: engine_core::Place,
    stall: Duration,
}

/// One answer of [`Listener::page`].
struct Page {
    batch: Batch,
    about: Vec<Option<NoticeAbout>>,
    prefs: Vec<NoticePref>,
    judged: tokio::time::Instant,
}

impl Listener {
    /// The next notices, asked together with the right to get them. `Err`: the stream has to end.
    /// `None`: nothing for now, because of the hours or because the database does not answer.
    fn page(
        &self,
        after: i64,
        passed: bool,
        skip: &HashSet<i64>,
    ) -> Result<Option<Page>, &'static str> {
        let user = self.dev.user_id;
        let read = || {
            if passed {
                self.s.passed(self.dev.id, user, after)?;
            }
            let prefs = self.s.settings(user)?;
            let batch = self
                .s
                .next_for(Some(self.dev.id), user, after, PAGE, skip)?;
            let about = self.s.about(user, &batch.rows);
            Ok::<_, EngineError>((prefs, batch, about))
        };
        let got = read();
        // After the reading, which can take long: these answers are about right now.
        match self.s.device_alive(&self.dev) {
            Ok(true) => {}
            Ok(false) => return Err("device removed"),
            Err(_) => return Ok(None),
        }
        match self.core.authorize_person(user, self.place, true) {
            Err(EngineError::Denied(_) | EngineError::Unauthenticated) => {
                return Err("not allowed");
            }
            Ok(()) if self.core.person_in_hours(user) => {}
            _ => return Ok(None),
        }
        Ok(got.ok().map(|(prefs, batch, about)| Page {
            batch,
            about,
            prefs,
            judged: tokio::time::Instant::now(),
        }))
    }
}

/// What was judged this long ago is judged again before it is sent. Counted from the end of the
/// judging: however slow the database is, what it just answered goes out.
const STALE: Duration = Duration::from_secs(1);

/// What a socket told its app, in order, and the app has not confirmed yet.
#[derive(Default)]
pub(crate) struct Told(VecDeque<i64>);

impl Told {
    /// An app that never confirms must not cost more and more memory.
    const MOST: usize = 1_000;

    pub(crate) fn add(&mut self, id: i64) {
        if self.0.len() >= Self::MOST {
            self.0.pop_front();
        }
        self.0.push_back(id);
    }

    /// The app has `id`, so it also has what this socket sent before it, but nothing else: an older
    /// notice may have been hidden.
    pub(crate) fn confirmed(&mut self, id: i64) -> Vec<i64> {
        match self.0.iter().rposition(|x| *x == id) {
            Some(at) => self.0.drain(..=at).collect(),
            None => vec![id],
        }
    }
}

async fn run(mut socket: WebSocket, to: Listener, after: Option<i64>, ping_every: Duration) {
    let (user, stall) = (to.dev.user_id, to.stall);
    // Subscribe first: a notice written while we catch up still wakes the loop.
    let mut events = to.core.hub().subscribe();
    let mut cursor = match after {
        Some(a) => a,
        // No `after`: only what is written from now on.
        None => {
            let s2 = to.s.clone();
            tokio::task::spawn_blocking(move || s2.list(user, None, 1))
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|v| v.first().map(|n| n.id))
                .unwrap_or(0)
        }
    };
    if !send(
        &mut socket,
        &json!({"type": "welcome", "cursor": cursor, "heartbeatSeconds": ping_every.as_secs().max(1)}),
        stall,
    )
    .await
    {
        return;
    }
    // The page is read beside the loop, so a slow database neither stops the heartbeat nor hides that
    // the app is gone. Outside the person's hours the cursor stays: the heartbeat brings what came
    // meanwhile once the hours are open again. The stream itself stays, closing it would tell the app
    // that its device was removed.
    let mut due = true;
    let mut passed = after.is_some();
    let mut sent = HashSet::new();
    let mut told = Told::default();
    let mut page: Option<tokio::task::JoinHandle<_>> = None;
    let mut beat = tokio::time::interval(ping_every);
    beat.reset();
    loop {
        if due && page.is_none() {
            due = false;
            let (t, skip) = (to.clone(), sent.clone());
            page = Some(tokio::task::spawn_blocking(move || {
                t.page(cursor, passed, &skip)
            }));
        }
        let read = async {
            match page.as_mut() {
                Some(p) => p.await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            r = read => {
                page = None;
                let Page { batch, about, prefs, judged } = match r {
                    Ok(Ok(Some(p))) => p,
                    Ok(Err(why)) => {
                        close(&mut socket, CLOSE_REVOKED, why).await;
                        return;
                    }
                    Ok(Ok(None)) | Err(_) => continue,
                };
                passed = false;
                due |= batch.more;
                let mut whole = true;
                for (n, a) in batch.rows.iter().zip(&about) {
                    if judged.elapsed() > STALE {
                        (due, whole) = (true, false);
                        break;
                    }
                    let m = json!({"type": "notice", "notice": notice_json(n, a.as_ref(), &prefs, to.lang)});
                    if !send(&mut socket, &m, stall).await { return; }
                    cursor = cursor.max(n.id);
                    sent.insert(n.id);
                    told.add(n.id);
                }
                if whole {
                    cursor = cursor.max(batch.upto);
                }
            }
            ev = events.recv() => match ev {
                Ok(Event::NoticeAdded { user: u, .. }) if u == user => due = true,
                Ok(_) => {}
                // Missed events: the table is the truth, read it again.
                Err(broadcast::error::RecvError::Lagged(_)) => due = true,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            m = socket.recv() => match m {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Text(t))) if t.as_str().contains("\"ping\"") => {
                    if !send(&mut socket, &json!({"type": "pong"}), stall).await { return; }
                }
                Some(Ok(Message::Text(t))) => {
                    if let Some(id) = ack_id(t.as_str()) {
                        let (s2, d, ids) = (to.s.clone(), to.dev.id, told.confirmed(id));
                        let _ = tokio::task::spawn_blocking(move || s2.ack_read(d, &ids)).await;
                    }
                }
                Some(Ok(_)) => {}
            },
            _ = beat.tick() => {
                // The device may have been removed (sign-out) or the account disabled: then the page
                // ends the stream. Also the safety net for a wake-up that was lost, and the moment a
                // title that opened is noticed.
                due = true;
                if !send(&mut socket, &json!({"type": "heartbeat", "cursor": cursor}), stall).await { return; }
            }
        }
    }
}
