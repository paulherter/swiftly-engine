//! Music requests, a request area of their own: `/music/requests*`, the search
//! behind them (`/music-requests/search`) and the admin routes for the music rights, the quota and
//! the Lidarr connection. Thin mapping over `engine_requests::MusicRequests`;
//! every rule lives there. Everything answers 404 while no music library has music on; requests answer
//! 404 `music_not_set_up` until a service is connected, Soulseek and Usenet without the music switch (`music_switch`). The video routes and the Seerr-compatible API never see these requests.

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use engine_domain::music_requests::MusicCatalog;
use engine_domain::music_requests::{
    MusicQuotaDefaults, MusicRequest, MusicRequestFilter, MusicRequestKind, MusicRights,
};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id};
use engine_requests::{
    Actor, ChartsInput, LidarrInput, LidarrProbeInput, MusicRequests, NewMusicRequest, SearchNow,
    SlskdInput, SlskdProbeInput, UsenetInput, UsenetProbeInput,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State};

pub(crate) type Svc = Option<Extension<MusicRequests>>;
/// So long the list waits to say whether something is an album or a single.
const LEARN: std::time::Duration = std::time::Duration::from_millis(1200);

type Catalog = Option<Extension<Arc<dyn MusicCatalog>>>;
pub(crate) type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    use axum::routing::{get, post};
    let small = DefaultBodyLimit::max(64 * 1024);
    vec![
        (
            "/music/requests",
            &["GET", "POST"],
            get(list).post(create).layer(small),
        ),
        ("/music/requests/rights", &["GET"], get(rights)),
        (
            "/music/requests/{id}",
            &["GET", "DELETE"],
            get(get_one).delete(delete_one),
        ),
        ("/music/requests/{id}/approve", &["POST"], post(approve)),
        ("/music/requests/{id}/retry", &["POST"], post(retry)),
        (
            "/music/requests/{id}/decline",
            &["POST"],
            post(decline).layer(small),
        ),
        (
            "/admin/music-request-rights",
            &["GET", "PUT"],
            get(get_rights).put(set_rights).layer(small),
        ),
        ("/music-requests/search", &["GET"], get(search)),
        ("/music-requests/albums/{mbid}", &["GET"], get(album_page)),
        ("/music-requests/artists/{mbid}", &["GET"], get(artist_page)),
        (
            "/admin/music-lidarr",
            &["GET", "PUT", "DELETE"],
            get(lidarr_get)
                .put(lidarr_save)
                .delete(lidarr_delete)
                .layer(small),
        ),
        (
            "/admin/music-lidarr/test",
            &["POST"],
            post(lidarr_test).layer(small),
        ),
        (
            "/admin/music-charts",
            &["GET", "PUT"],
            get(charts_get).put(charts_save),
        ),
        ("/admin/music-lidarr/run", &["POST"], post(lidarr_run)),
        (
            "/admin/music-slskd",
            &["GET", "PUT", "DELETE"],
            get(slskd_get)
                .put(slskd_save)
                .delete(slskd_delete)
                .layer(small),
        ),
        (
            "/admin/music-slskd/test",
            &["POST"],
            post(slskd_test).layer(small),
        ),
        ("/admin/music-slskd/run", &["POST"], post(slskd_run)),
        (
            "/admin/music-usenet",
            &["GET", "PUT", "DELETE"],
            get(usenet_get)
                .put(usenet_save)
                .delete(usenet_delete)
                .layer(small),
        ),
        (
            "/admin/music-usenet/test",
            &["POST"],
            post(usenet_test).layer(small),
        ),
        ("/admin/music-usenet/run", &["POST"], post(usenet_run)),
        ("/admin/music-usenet/wanted", &["GET"], get(usenet_wanted)),
        (
            "/admin/music-usenet/quarantine",
            &["GET"],
            get(usenet_quarantine),
        ),
        (
            "/admin/music-usenet/quarantine/{id}",
            &["DELETE"],
            axum::routing::delete(usenet_quarantine_delete),
        ),
        (
            "/admin/music-usenet/quarantine/{id}/release",
            &["POST"],
            post(usenet_quarantine_release),
        ),
        ("/admin/music-wanted", &["GET"], get(wanted_list)),
        (
            "/admin/music-wanted/{id}",
            &["DELETE"],
            axum::routing::delete(wanted_cancel),
        ),
        (
            "/admin/music-wanted/{id}/retry",
            &["POST"],
            post(wanted_retry),
        ),
        ("/admin/music-quarantine", &["GET"], get(quarantine_list)),
        (
            "/admin/music-quarantine/{id}",
            &["DELETE"],
            axum::routing::delete(quarantine_delete),
        ),
        (
            "/admin/music-quarantine/{id}/release",
            &["POST"],
            post(quarantine_release),
        ),
        (
            "/admin/music-request-quota",
            &["GET", "PUT"],
            get(quota).put(set_quota).layer(small),
        ),
    ]
}

pub(crate) fn svc(s: Svc) -> Result<MusicRequests, ApiError> {
    s.map(|Extension(s)| s)
        .ok_or(ApiError(EngineError::NotFound))
}

pub(crate) fn actor(a: &Authed) -> Actor {
    Actor {
        id: a.session.user.id,
        admin: a.session.user.policy.is_administrator && !a.session.device.pin_login,
    }
}

pub(crate) async fn blk<T: Send + 'static>(
    s: &MusicRequests,
    f: impl FnOnce(&MusicRequests) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let s = s.clone();
    tokio::task::spawn_blocking(move || f(&s))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

fn ok<T: serde::Serialize>(v: &T) -> Out {
    Ok(Json(
        serde_json::to_value(v).map_err(|e| ApiError(EngineError::Io(e.to_string())))?,
    ))
}

fn local_id(s: &str) -> Result<Id, ApiError> {
    s.parse::<Id>().map_err(|_| ApiError(EngineError::NotFound))
}

/// The requests as the caller reads them; who manages them also gets `userName`. `percent` and `primaryType` stand only
/// where the server knows them, `errorCode` only where there is one.
pub fn requests_json(s: &MusicRequests, who: &Actor, rows: &[MusicRequest]) -> Vec<Value> {
    let names = s.names(who, rows);
    let percent = s.percent(rows);
    let codes = s.error_codes(rows);
    let types = s.release_types(rows);
    let songs = s.songs_from(rows);
    let searched = s.searched_at(rows);
    let days = s.release_days(rows);
    let has_songs = rows.iter().any(|r| r.kind == MusicRequestKind::Track);
    let covers = if has_songs {
        s.song_covers()
    } else {
        HashMap::new()
    };
    rows.iter()
        .map(|r| {
            let mut v = plain_json(r);
            if let Some(n) = names.get(&r.user_id) {
                v["userName"] = json!(n);
            }
            if let Some(p) = percent.get(&r.id) {
                v["percent"] = json!(p);
            }
            if let Some(t) = types.get(&r.id) {
                v["primaryType"] = json!(t);
            }
            if let Some(at) = searched.get(&r.id).filter(|_| !percent.contains_key(&r.id)) {
                v["searchedAt"] = json!(at);
            }
            if let Some(day) = days.get(&r.id) {
                v["notOut"] = json!({"on": day});
            }
            if let Some(c) = codes.get(&r.id) {
                v["errorCode"] = json!(c);
            }
            if let Some(c) = covers.get(&r.id.to_string()) {
                v["coverUrl"] = json!(c);
            }
            if let Some(from) = songs.get(&r.id) {
                v["songFrom"] = json!(from);
                v["songFrom"]["coverUrl"] = json!(format!(
                    "/swiftly/v1/music/cover/release-group/{}",
                    from.release_group
                ));
            }
            v
        })
        .collect()
}

pub fn request_json(s: &MusicRequests, who: &Actor, r: &MusicRequest) -> Value {
    requests_json(s, who, std::slice::from_ref(r)).remove(0)
}

fn plain_json(r: &MusicRequest) -> Value {
    json!({
        "area": "music",
        "id": r.id.to_string(),
        "kind": r.kind,
        "mbid": r.mbid,
        "title": r.title,
        "artist": r.artist,
        "state": r.state,
        "userId": r.user_id.to_string(),
        "approvedBy": r.approved_by.map(|i| i.to_string()),
        "error": r.error,
        "createdAt": r.created_at,
        "updatedAt": r.updated_at,
    })
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    state: Option<String>,
    mine: Option<bool>,
    limit: Option<u32>,
    offset: Option<u32>,
    /// With the single songs of whole playlists; else those stand in `/music/request-groups` only.
    grouped: Option<bool>,
}

async fn list(a: Authed, s: Svc, c: Catalog, V1Query(q): V1Query<ListQuery>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let state = match q.state.as_deref() {
        None | Some("") => None,
        Some(t) => Some(
            t.parse::<RequestState>()
                .map_err(|m| ApiError(EngineError::invalid("state", m)))?,
        ),
    };
    let f = MusicRequestFilter {
        user: q.mine.unwrap_or(false).then_some(who.id),
        state,
        limit: q.limit.unwrap_or(50),
        offset: q.offset.unwrap_or(0),
        no_groups: !q.grouped.unwrap_or(false),
    };
    let (rows, open) = blk(&s, move |s| {
        let rows = s.list(&who, f)?;
        let open = s.lacks_types(&rows);
        Ok((rows, open))
    })
    .await?;
    let rows = Arc::new(rows);
    if open {
        let (me, all) = (s.clone(), Arc::clone(&rows));
        let learn = tokio::spawn(async move {
            let cat = c.map(|Extension(c)| c);
            me.learn_types(cat.as_deref(), &all).await;
        });
        // A moment is enough for most; the rest is right at the next look.
        let _ = tokio::time::timeout(LEARN, learn).await;
    }
    let who = actor(&a);
    let rows = blk(&s, move |s| Ok(requests_json(s, &who, &rows))).await?;
    Ok(Json(json!({"requests": rows})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateBody {
    kind: MusicRequestKind,
    mbid: String,
    title: String,
    artist: Option<String>,
    /// Of a song: the `coverUrl` it stood there with.
    cover_url: Option<String>,
}

async fn create(a: Authed, s: Svc, V1Json(b): V1Json<CreateBody>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let n = NewMusicRequest {
        kind: b.kind,
        mbid: b.mbid,
        title: b.title,
        artist: b.artist,
    };
    let r = blk(&s, move |s| {
        if !s.may_ask(&who)? {
            return Err(EngineError::Forbidden);
        }
        let song = n.kind == MusicRequestKind::Track;
        let r = s.create(&who, n)?;
        if let Some(c) = b.cover_url.filter(|_| song) {
            s.note_cover(r.id, &c);
        }
        Ok(request_json(s, &who, &r))
    })
    .await?;
    Ok(Json(r))
}

async fn rights(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let (rights, may_ask, left) = blk(&s, move |s| {
        Ok((s.rights(&who)?, s.may_ask(&who)?, s.quota_left(&who)?))
    })
    .await?;
    let mut v =
        serde_json::to_value(rights).map_err(|e| ApiError(EngineError::Io(e.to_string())))?;
    // `perm` stays what the person was given; `request` says whether asking works now.
    v["request"] = json!(may_ask);
    if let Some(n) = left {
        v["left"] = json!({"albums": n});
    }
    Ok(Json(v))
}

#[derive(Deserialize)]
struct RawId(String);

async fn get_one(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    // A bad id is "not found" only while music is on; off wins, so the area stays invisible.
    let id = local_id(&id);
    let r = blk(&s, move |s| {
        let r = s.get(&who, id.map_err(|_| EngineError::NotFound)?)?;
        Ok(request_json(s, &who, &r))
    })
    .await?;
    Ok(Json(r))
}

async fn delete_one(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let id = local_id(&id)?;
    s.delete_and_stop(&who, id).await.map_err(ApiError)?;
    Ok(Json(json!({"deleted": true})))
}

async fn approve(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let id = local_id(&id)?;
    let r = blk(&s, move |s| {
        Ok(request_json(s, &who, &s.approve(&who, id)?))
    })
    .await?;
    Ok(Json(r))
}

/// `POST /music/requests/{id}/retry`: searched for once more, after it failed or nothing was found.
async fn retry(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let id = local_id(&id)?;
    let r = blk(&s, move |s| Ok(request_json(s, &who, &s.retry(&who, id)?))).await?;
    Ok(Json(r))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DeclineBody {
    reason: Option<String>,
}

async fn decline(
    a: Authed,
    s: Svc,
    V1Path(RawId(id)): V1Path<RawId>,
    V1Json(b): V1Json<DeclineBody>,
) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let id = local_id(&id)?;
    let r = blk(&s, move |s| {
        Ok(request_json(s, &who, &s.decline(&who, id, b.reason)?))
    })
    .await?;
    Ok(Json(r))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RightsQuery {
    user_id: Option<Id>,
}

/// `GET /admin/music-request-rights?userId=`: no `userId` = the default row.
async fn get_rights(a: Authed, s: Svc, V1Query(q): V1Query<RightsQuery>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.rights_view(&who, q.user_id)).await?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RightsBody {
    user_id: Option<Id>,
    rights: MusicRights,
}

async fn set_rights(a: Authed, s: Svc, V1Json(b): V1Json<RightsBody>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.set_rights(&who, b.user_id, &b.rights)).await?;
    Ok(Json(json!({"saved": true})))
}

async fn quota(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.quota_defaults(&who)).await?)
}

async fn set_quota(a: Authed, s: Svc, V1Json(b): V1Json<MusicQuotaDefaults>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.set_quota_defaults(&who, b)).await?;
    Ok(Json(json!({"saved": true})))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    kinds: Option<String>,
    #[serde(default)]
    parts: bool,
}

/// The kinds a search asks for: `artist`, `album`, `track`, comma separated. Without `kinds` it
/// is artists and albums, as before.
fn search_kinds(raw: Option<&str>) -> Result<(bool, bool, bool), ApiError> {
    let Some(raw) = raw else {
        return Ok((true, true, false));
    };
    let (mut artist, mut album, mut track) = (false, false, false);
    for k in raw.split(',').map(str::trim).filter(|k| !k.is_empty()) {
        match k {
            "artist" => artist = true,
            "album" => album = true,
            "track" => track = true,
            _ => {
                return Err(ApiError(EngineError::invalid(
                    "kinds",
                    "artist, album or track, comma separated",
                )));
            }
        }
    }
    if !(artist || album || track) {
        return Err(ApiError(EngineError::invalid(
            "kinds",
            "artist, album or track, comma separated",
        )));
    }
    Ok((artist, album, track))
}

/// `GET /music-requests/search?q=&kinds=`: artists and albums from Lidarr's catalogue or
/// MusicBrainz and, when asked, tracks from MusicBrainz. Every hit says `inLibrary` and names a request the caller
/// can see. Needs the right to request; the answers are cached and paced by the catalog. With `parts=true`
/// it does not wait for the slower source: `partial` and `retryAfterSecs` say that there is more to come.
async fn search(a: Authed, s: Svc, c: Catalog, V1Query(q): V1Query<SearchQuery>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let (artist, album, track) = search_kinds(q.kinds.as_deref())?;
    blk(&s, move |s| s.may_search(&who)).await?;
    let cat = c.map(|Extension(c)| c);
    let things = async {
        if !artist && !album {
            return Ok(SearchNow::default());
        }
        if q.parts {
            return s.search_now(cat.as_deref(), &q.q).await;
        }
        let found = s.search_outside(cat.as_deref(), &q.q).await?;
        Ok(SearchNow {
            found,
            ..SearchNow::default()
        })
    };
    // Songs nobody here can bring are not offered.
    let songs = track && !blk(&s, |s| Ok(s.only_albums())).await?;
    let tracks = async {
        if !songs {
            return Ok(track.then(Vec::new));
        }
        match cat.as_deref() {
            Some(cat) => cat.search_tracks(&q.q).await.map(Some),
            None => Err(EngineError::External {
                provider: "musicbrainz".into(),
            }),
        }
    };
    let (things, tracks) = tokio::join!(things, tracks);
    let (now, tracks) = (things.map_err(ApiError)?, tracks.map_err(ApiError)?);
    let mut found = now.found;
    if !artist {
        found.artists.clear();
    }
    if !album {
        found.albums.clear();
    }
    let (who, text) = (actor(&a), q.q);
    let mut all = blk(&s, move |s| {
        Ok(s.flag_search(&who, found, tracks).library_first(&text))
    })
    .await?;
    all.partial = now.partial;
    all.retry_after_secs = now.again.map(|a| a.as_secs());
    ok(&all)
}

pub(crate) fn mbid_of(raw: &str) -> Result<String, ApiError> {
    let ok = raw.len() == 36
        && raw.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    if ok {
        Ok(raw.to_ascii_lowercase())
    } else {
        Err(ApiError(EngineError::NotFound))
    }
}

#[derive(Deserialize)]
pub(crate) struct MbidPath(pub(crate) String);

/// The links into the library lead only where this person may go.
async fn openable_of(
    st: &V1State,
    a: &Authed,
    ids: Vec<String>,
) -> Result<std::collections::HashSet<String>, ApiError> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let s = a.session.clone();
    crate::blocking(&st.core, move |c| {
        crate::music_world::openable(c, &s, ids.into_iter())
    })
    .await
}

/// `GET /music-requests/albums/{mbid}`: an album (release group) with its track list and the
/// flags; 404 for an unknown album.
async fn album_page(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    c: Catalog,
    V1Path(MbidPath(id)): V1Path<MbidPath>,
) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.may_search(&who)).await?;
    let id = mbid_of(&id)?;
    let cat = c.map(|Extension(c)| c);
    let d = s
        .album_outside(cat.as_deref(), &id)
        .await
        .map_err(ApiError)?
        .ok_or(ApiError(EngineError::NotFound))?;
    let mut p = blk(&s, move |s| Ok(s.flag_album_page(&who, d))).await?;
    let here = p.album.library_album_id.iter().cloned().collect();
    let open = openable_of(&st, &a, here).await?;
    p.album.library_album_id = p.album.library_album_id.filter(|i| open.contains(i));
    ok(&p)
}

/// `GET /music-requests/artists/{mbid}`: an artist with their albums and the flags.
async fn artist_page(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    c: Catalog,
    V1Path(MbidPath(id)): V1Path<MbidPath>,
) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.may_search(&who)).await?;
    let id = mbid_of(&id)?;
    let cat = c.map(|Extension(c)| c);
    let now = s
        .artist_outside(cat.as_deref(), &id)
        .await
        .map_err(ApiError)?
        .ok_or(ApiError(EngineError::NotFound))?;
    let mut p = blk(&s, move |s| Ok(s.flag_artist_page(&who, now))).await?;
    let albums = p.albums.iter().filter_map(|f| f.library_album_id.clone());
    let here = albums.chain(p.artist.library_artist_id.clone()).collect();
    let open = openable_of(&st, &a, here).await?;
    p.artist.library_artist_id = p.artist.library_artist_id.filter(|i| open.contains(i));
    for f in &mut p.albums {
        f.library_album_id = f.library_album_id.take().filter(|i| open.contains(i));
    }
    ok(&p)
}

async fn lidarr_get(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.lidarr_get(&who)).await?;
    Ok(Json(json!({"lidarr": v})))
}

async fn lidarr_save(a: Authed, s: Svc, V1Json(b): V1Json<LidarrInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.lidarr_save(&who, b)).await?)
}

async fn lidarr_delete(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.lidarr_delete(&who)).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn lidarr_test(a: Authed, s: Svc, V1Json(b): V1Json<LidarrProbeInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&s.lidarr_probe(&who, b).await.map_err(ApiError)?)
}

/// Which chart the library keeps by itself, and how that goes.
async fn charts_get(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.charts_get(&who)).await?)
}

async fn charts_save(a: Authed, s: Svc, V1Json(b): V1Json<ChartsInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.charts_save(&who, b)).await?)
}

async fn lidarr_run(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&s.lidarr_run_now(&who).await.map_err(ApiError)?)
}

async fn slskd_get(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.slskd_get(&who)).await?;
    Ok(Json(json!({"slskd": v})))
}

async fn slskd_save(a: Authed, s: Svc, V1Json(b): V1Json<SlskdInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.slskd_save(&who, b)).await?)
}

async fn slskd_delete(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    s.slskd_remove(&who).await.map_err(ApiError)?;
    Ok(Json(json!({"deleted": true})))
}

async fn slskd_test(a: Authed, s: Svc, V1Json(b): V1Json<SlskdProbeInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&s.slskd_probe(&who, b).await.map_err(ApiError)?)
}

async fn slskd_run(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&s.slskd_run_now(&who).await.map_err(ApiError)?)
}

async fn usenet_get(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.usenet_get(&who)).await?;
    Ok(Json(json!({"usenet": v})))
}

async fn usenet_save(a: Authed, s: Svc, V1Json(b): V1Json<UsenetInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&blk(&s, move |s| s.usenet_save(&who, b)).await?)
}

async fn usenet_delete(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    s.usenet_remove(&who).await.map_err(ApiError)?;
    Ok(Json(json!({"deleted": true})))
}

async fn usenet_test(a: Authed, s: Svc, V1Json(b): V1Json<UsenetProbeInput>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&s.usenet_probe(&who, b).await.map_err(ApiError)?)
}

async fn usenet_run(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    ok(&s.usenet_run_now(&who).await.map_err(ApiError)?)
}

/// `GET /admin/music-usenet/wanted`: every album Usenet works on, wanted ones first.
async fn usenet_wanted(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.usenet_wanted(&who)).await?;
    Ok(Json(json!({"wanted": v})))
}

/// `GET /admin/music-usenet/quarantine`: Usenet folders that failed the check, with why.
async fn usenet_quarantine(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.usenet_quarantine(&who)).await?;
    Ok(Json(json!({"quarantine": v})))
}

/// `POST /admin/music-usenet/quarantine/{id}/release`: the folder is the album after all.
async fn usenet_quarantine_release(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.usenet_quarantine_release(&who, &id)).await?;
    Ok(Json(json!({"released": true})))
}

/// `DELETE /admin/music-usenet/quarantine/{id}`: the files are thrown away.
async fn usenet_quarantine_delete(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.usenet_quarantine_delete(&who, &id)).await?;
    Ok(Json(json!({"deleted": true})))
}

/// `GET /admin/music-wanted`: every album slskd works on, wanted ones first.
async fn wanted_list(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.wanted_list(&who)).await?;
    Ok(Json(json!({"wanted": v})))
}

async fn wanted_retry(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let id = local_id(&id);
    // slskd first; a request it holds no job for may be a Usenet one.
    blk(&s, move |s| {
        let id = id.map_err(|_| EngineError::NotFound)?;
        match s.wanted_retry(&who, id) {
            Err(EngineError::NotFound) => s.usenet_wanted_retry(&who, id),
            r => r,
        }
    })
    .await?;
    Ok(Json(json!({"retry": true})))
}

/// `GET /admin/music-quarantine`: folders that failed the check after the download, with why.
async fn quarantine_list(a: Authed, s: Svc) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let v = blk(&s, move |s| s.quarantine_list(&who)).await?;
    Ok(Json(json!({"quarantine": v})))
}

/// `POST /admin/music-quarantine/{id}/release`: the folder is the album after all.
async fn quarantine_release(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.quarantine_release(&who, &id)).await?;
    Ok(Json(json!({"released": true})))
}

/// `DELETE /admin/music-quarantine/{id}`: the files are thrown away.
async fn quarantine_delete(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.quarantine_delete(&who, &id)).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn wanted_cancel(a: Authed, s: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (s, who) = (svc(s)?, actor(&a));
    let id = local_id(&id)?;
    match s.wanted_cancel(&who, id).await {
        Err(EngineError::NotFound) => s.usenet_wanted_cancel(&who, id).await,
        r => r,
    }
    .map_err(ApiError)?;
    Ok(Json(json!({"cancelled": true})))
}
