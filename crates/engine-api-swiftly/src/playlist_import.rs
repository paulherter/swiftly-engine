//! Playlists from a file (`/playlists/import*`), what is missing in them (`/playlists/{id}/missing*`) and the request for all
//! of it as one line (`/music/request-groups*`). Thin mapping over `engine_requests::playlist_import`; every rule lives there.
//! The playlist itself keeps answering with real songs only.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use engine_core::{Core, Session};
use engine_domain::playlist_import::{MissingSong, PlaylistImport, SongState, WantedSong};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id};
use engine_requests::Actor;
use engine_requests::playlist_import::{NewImport, Pick, PlaylistImports, Uncertain};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::error::ApiError;
use crate::extract::{Authed, AuthedBig, V1Json, V1Path, V1Query};
use crate::music_requests::{Out, actor};
use crate::{Entry, V1State};

/// A file as JSON text: its own limit is in `playlist_import::parse`, the rest is for the signs JSON writes with more letters.
const BODY: usize = 16 * 1024 * 1024;

pub(crate) type Svc = Option<Extension<PlaylistImports>>;

pub(crate) fn routes() -> Vec<Entry> {
    let file = DefaultBodyLimit::max(BODY);
    let small = DefaultBodyLimit::max(1024 * 1024);
    vec![
        (
            "/playlists/import/preview",
            &["POST"],
            post(preview).layer(file),
        ),
        ("/playlists/import", &["POST"], post(import).layer(file)),
        ("/playlists/{id}/missing", &["GET"], get(missing)),
        (
            "/playlists/{id}/missing/remove",
            &["POST"],
            post(remove).layer(small),
        ),
        ("/playlists/{id}/missing/request", &["POST"], post(request)),
        ("/music/request-groups", &["GET"], get(groups)),
        (
            "/music/request-groups/{id}",
            &["GET", "DELETE"],
            get(group).delete(cancel),
        ),
        (
            "/music/request-groups/{id}/approve",
            &["POST"],
            post(approve),
        ),
        (
            "/music/request-groups/{id}/decline",
            &["POST"],
            post(decline),
        ),
    ]
}

async fn run<T: Send + 'static>(
    s: Svc,
    f: impl FnOnce(&PlaylistImports) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let Extension(s) = s.ok_or(ApiError(EngineError::NotFound))?;
    tokio::task::spawn_blocking(move || f(&s))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

/// Reading a file and the whole library is work: two at a time, the others wait.
async fn turn() -> Option<tokio::sync::SemaphorePermit<'static>> {
    static TURNS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(2));
    TURNS.acquire().await.ok()
}

fn seen(core: Core, s: Session) -> impl Fn(Id, &[Id]) -> engine_domain::Result<HashSet<Id>> {
    move |_, ids| core.tracks_seen(&s, ids)
}

fn song_json(s: &WantedSong) -> Value {
    json!({
        "title": s.title,
        "artist": s.artist,
        "album": Some(&s.album).filter(|a| !a.is_empty()),
        "durationMs": s.duration_ms,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileBody {
    /// Its name: what the playlist may be called, and how it is known again.
    file_name: String, // lint-security: allow SEC-26 only a name to show, no file is opened by it
    /// The whole text of the file.
    text: String,
    /// Which playlist of the file, where it has more than one; 0 is the first.
    #[serde(default)]
    list: usize,
}

async fn preview(
    State(st): State<V1State>,
    AuthedBig(a, place): AuthedBig,
    s: Svc,
    V1Json(b): V1Json<FileBody>,
) -> Out {
    let _turn = turn().await;
    let (who, see) = (a.session.user.id, seen(st.core.clone(), a.session));
    let p = run(s, move |s| {
        let _place = place;
        s.preview(who, &b.text, &b.file_name, b.list, &see)
    })
    .await?;
    let uncertain = |u: &Uncertain| {
        let mut v = song_json(&u.song);
        v["index"] = json!(u.index);
        v["isNew"] = json!(u.new);
        v["likely"] = json!(u.likely);
        v["options"] = u
            .options
            .iter()
            .map(|o| {
                json!({"id": o.id.to_string(), "title": o.title, "artist": o.artist, "album": o.album, "durationMs": o.duration_ms})
            })
            .collect();
        v
    };
    Ok(Json(json!({
        "lists": p.lists.iter().map(|(n, c)| json!({"name": n, "count": c})).collect::<Vec<_>>(),
        "list": p.list,
        "name": p.name,
        "total": p.total,
        "found": p.found,
        "missing": p.missing,
        "uncertain": p.uncertain.iter().map(uncertain).collect::<Vec<_>>(),
        // The file was imported before: `into` of the import adds its new songs to this playlist.
        "before": p.before.map(|b| json!({"playlistId": b.playlist.to_string(), "name": b.name, "found": b.found, "missing": b.missing})),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportBody {
    #[serde(flatten)]
    file: FileBody,
    #[serde(default)]
    name: String,
    /// For the uncertain songs, by their `index`: the id of an option, `missing` or `out`.
    #[serde(default)]
    picks: HashMap<String, String>,
    /// Add what is new to this playlist.
    into: Option<Id>,
}

async fn import(
    State(st): State<V1State>,
    AuthedBig(a, place): AuthedBig,
    s: Svc,
    V1Json(b): V1Json<ImportBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let _turn = turn().await;
    let (who, see) = (a.session.user.id, seen(st.core.clone(), a.session));
    let bad = || ApiError(EngineError::invalid("picks", "index to id, missing or out"));
    let mut picks = HashMap::new();
    for (i, p) in &b.picks {
        let pick = match p.as_str() {
            "missing" => Pick::Missing,
            "out" => Pick::Out,
            id => Pick::Track(id.parse().map_err(|_| bad())?),
        };
        picks.insert(i.parse::<usize>().map_err(|_| bad())?, pick);
    }
    let n = NewImport {
        text: b.file.text,
        file: b.file.file_name,
        list: b.file.list,
        name: b.name,
        picks,
        into: b.into,
    };
    let r = run(s, move |s| {
        let _place = place;
        s.import(who, n, &see)
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"playlistId": r.playlist.to_string(), "found": r.found, "missing": r.missing})),
    ))
}

/// `missing` (nobody asked), `waiting`, `coming`, `notFound` or `failed`.
fn state_of(m: &MissingSong) -> &'static str {
    use engine_domain::music_requests::NOTHING_FOUND;
    match (m.state, m.request_state) {
        (SongState::Waiting, _) => "waiting",
        (SongState::Unknown, _) => "notFound",
        (SongState::Asked, Some(RequestState::Failed | RequestState::Declined)) => "failed",
        (SongState::Asked, Some(_))
            if m.request_error
                .as_deref()
                .is_some_and(|e| e.starts_with(NOTHING_FOUND)) =>
        {
            "notFound"
        }
        (SongState::Asked, Some(_)) => "coming",
        _ => "missing",
    }
}

fn missing_json(m: &MissingSong) -> Value {
    let mut v = song_json(&m.song);
    v["id"] = json!(m.id.to_string());
    v["state"] = json!(state_of(m));
    v
}

async fn missing(State(st): State<V1State>, a: Authed, s: Svc, V1Path(id): V1Path<Id>) -> Out {
    let (who, core) = (actor(&a), st.core.clone());
    let v = run(s, move |s| {
        // A list of somebody else, or none at all, is not there.
        core.playlist(&a.session, id)?;
        let Some((i, songs)) = s.missing(who.id, id)? else {
            return Ok(json!({"songs": [], "mayRequest": false}));
        };
        let gaps: Vec<u32> = songs.iter().map(|m| m.gap).collect();
        let places = core.playlist_places(&a.session, id, &gaps)?;
        let rows: Vec<Value> = songs
            .iter()
            .zip(places)
            .map(|(m, before)| {
                let mut v = missing_json(m);
                // So many songs of the playlist, as this person sees it, stand before it.
                v["before"] = json!(before);
                v
            })
            .collect();
        let asked = i.group != engine_domain::playlist_import::GroupState::None;
        Ok(json!({
            "songs": rows,
            "mayRequest": s.may_ask(&who),
            "group": asked.then(|| group_json(s, &who, &i)),
        }))
    })
    .await?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct Ids {
    ids: Vec<Id>,
}

async fn remove(
    a: Authed,
    s: Svc,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<Ids>,
) -> Result<StatusCode, ApiError> {
    let who = a.session.user.id;
    run(s, move |s| s.drop_missing(who, id, &b.ids)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn request(a: Authed, s: Svc, V1Path(id): V1Path<Id>) -> Out {
    let who = actor(&a);
    Ok(Json(
        run(s, move |s| Ok(group_json(s, &who, &s.ask(&who, id)?))).await?,
    ))
}

fn group_json(s: &PlaylistImports, who: &Actor, i: &PlaylistImport) -> Value {
    let (decide, cancel) = s.may(who, i);
    let c = i.counts;
    json!({
        "id": i.id.to_string(),
        "name": i.name,
        "playlistId": i.playlist.filter(|_| i.owner == who.id).map(|p| p.to_string()),
        "userId": i.owner.to_string(),
        // `pending` (somebody has to say yes), `running` or `declined`.
        "state": i.group.as_str(),
        // Why it rests: `limit` or `service`.
        "held": i.held.filter(|_| c.waiting > 0).map(|h| h.as_str()),
        "total": c.total,
        "here": c.here,
        "coming": c.coming,
        "waiting": c.waiting,
        // Of those that wait: songs nobody said yes to yet.
        "undecided": c.undecided,
        "failed": c.failed,
        "notFound": c.unknown,
        "requestedAt": i.asked_at,
        "mayDecide": decide && i.group.as_str() == "pending",
        "mayCancel": cancel,
    })
}

/// Who asked, for those who decide.
fn named(
    core: &Core,
    who: &Actor,
    s: &PlaylistImports,
    rows: &[PlaylistImport],
) -> engine_domain::Result<Vec<Value>> {
    let mut names: HashMap<Id, Option<String>> = HashMap::new();
    rows.iter()
        .map(|i| {
            let mut v = group_json(s, who, i);
            if s.may(who, i).0 {
                let n = names
                    .entry(i.owner)
                    .or_insert_with(|| core.user_name(i.owner));
                v["userName"] = json!(n);
            }
            Ok(v)
        })
        .collect()
}

async fn groups(State(st): State<V1State>, a: Authed, s: Svc) -> Out {
    let (who, core) = (actor(&a), st.core.clone());
    let rows = run(s, move |s| named(&core, &who, s, &s.groups(&who)?)).await?;
    Ok(Json(json!({"groups": rows})))
}

async fn group(State(st): State<V1State>, a: Authed, s: Svc, V1Path(id): V1Path<Id>) -> Out {
    let (who, core) = (actor(&a), st.core.clone());
    let v = run(s, move |s| {
        let i = s.group(&who, id)?;
        let songs: Vec<Value> = s.group_songs(&who, id)?.iter().map(missing_json).collect();
        let mut v = named(&core, &who, s, std::slice::from_ref(&i))?.remove(0);
        v["songs"] = json!(songs);
        Ok(v)
    })
    .await?;
    Ok(Json(v))
}

async fn cancel(a: Authed, s: Svc, V1Path(id): V1Path<Id>) -> Result<StatusCode, ApiError> {
    let Extension(s) = s.ok_or(ApiError(EngineError::NotFound))?;
    let who = actor(&a);
    // It goes through to the end also when the browser is closed.
    tokio::spawn(async move { s.cancel(&who, id).await })
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seen {
    /// `requestedAt` of the group the yes is for.
    requested_at: Option<i64>,
}

async fn approve(a: Authed, s: Svc, V1Path(id): V1Path<Id>, V1Query(seen): V1Query<Seen>) -> Out {
    let who = actor(&a);
    Ok(Json(
        run(s, move |s| {
            Ok(group_json(
                s,
                &who,
                &s.approve(&who, id, seen.requested_at)?,
            ))
        })
        .await?,
    ))
}

async fn decline(a: Authed, s: Svc, V1Path(id): V1Path<Id>) -> Out {
    let who = actor(&a);
    Ok(Json(
        run(s, move |s| Ok(group_json(s, &who, &s.decline(&who, id)?))).await?,
    ))
}
