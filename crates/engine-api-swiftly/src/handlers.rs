use std::str::FromStr;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use engine_auth::ClientAuth;
use engine_core::{LoginRequest, list_rule};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, SortField, SortOrder};
use serde::Deserialize;
use swiftly_proto::v1 as w;

use crate::cookie::{Secure, WantsCookie};
use crate::error::{ApiError, invalid};
use crate::extract::{Authed, PeerInfo, SetupOpen, V1Json, V1Path, V1Query, looks_like_gateway};
use crate::{V1State, blocking, map};

/// Any other method on `/setup`: 404 once an admin exists, else 405.
pub async fn setup_other(State(st): State<V1State>, _open: SetupOpen) -> StatusCode {
    let _ = st;
    StatusCode::METHOD_NOT_ALLOWED
}

pub async fn unknown() -> ApiError {
    ApiError(EngineError::NotFound)
}

pub async fn health(State(st): State<V1State>) -> Json<w::Health> {
    Json(w::Health {
        status: st.health.status(),
        problems: st.health.public(),
    })
}

/// The full problems with fix lines (admin).
pub async fn admin_health(
    State(st): State<V1State>,
    a: Authed,
) -> Result<Json<w::AdminHealth>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    Ok(Json(w::AdminHealth {
        status: st.health.status(),
        problems: st.health.problems(),
        metadata: st.health.metadata(),
        lights: st.health.lights(),
    }))
}

pub async fn system(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    svc: Option<axum::extract::Extension<engine_requests::Requests>>,
    proxy: Option<axum::extract::Extension<crate::requests_switch::SeerrProxyOn>>,
    music_requests: Option<axum::extract::Extension<engine_requests::MusicRequests>>,
    music_on: Option<axum::extract::Extension<crate::MusicOn>>,
) -> Result<Json<w::System>, ApiError> {
    let hidden = crate::advanced::offered(&st.core, &svc);
    use engine_core::requests_switch::RequestBackend;
    let delete_title = match &svc {
        Some(s) if s.released().delete_title => {
            crate::requests::backend(&st, s, proxy.is_some()).await == RequestBackend::BuiltIn
                && crate::requests::own_deletes(s).await
        }
        _ => false,
    };
    let delete_requests = match &svc {
        Some(s) if s.takes_delete_asks() => {
            crate::requests::backend(&st, s, proxy.is_some()).await == RequestBackend::BuiltIn
        }
        _ => false,
    };
    let music_requests =
        crate::music_switch::requests_there(&st, music_requests.map(|axum::Extension(m)| m)).await;
    let src = crate::requests_switch::sources(&st, svc, proxy).await;
    let (setup_required, setup_pending, requests_enabled, requests_source) =
        blocking(&st.core, move |c| {
            Ok((
                c.setup_required()?,
                c.setup_pending().unwrap_or(false),
                c.requests_enabled(src),
                c.requests_source(src),
            ))
        })
        .await?;
    Ok(Json(w::System {
        name: st.core.server_name(),
        server_id: st.core.server_id(),
        version: st.info.version.clone(),
        product: "swiftly-engine".into(),
        api_version: swiftly_proto::SWIFTLY_MARKER_VALUE.into(),
        features: crate::features(crate::FeatureSwitches {
            quick_connect: st.core.quick_connect_enabled(),
            requests: requests_enabled,
            music_requests,
            music_fetch: music_on.is_some(),
            delete_title,
            delete_requests: delete_requests && requests_enabled,
            hidden,
        }),
        setup_required,
        setup_pending: setup_pending && !setup_required,
        requests_enabled,
        requests_source: if requests_enabled {
            requests_source.as_str().into()
        } else {
            engine_core::requests_switch::RequestSource::Off
                .as_str()
                .into()
        },
        started_at: st.info.started_at,
        status: st.health.status(),
        problems: public_with_peer(&st, &peer),
    }))
}

/// The public problems, plus `shared_client_ip` when this very request comes from a gateway.
fn public_with_peer(
    st: &V1State,
    peer: &engine_api_jellyfin::extract::Peer,
) -> Vec<w::PublicProblem> {
    let mut p = st.health.public();
    if looks_like_gateway(peer) {
        p.push(w::PublicProblem {
            id: "shared_client_ip".into(),
            severity: w::Severity::Warning,
        });
    }
    p
}

pub(crate) fn login_response(st: &V1State, ok: engine_core::LoginOk) -> w::LoginResponse {
    w::LoginResponse {
        user: w::User {
            id: ok.user.id,
            name: ok.user.name.clone(),
            is_admin: ok.is_admin(),
            can_download: ok.user.policy.enable_content_downloading,
        },
        token: ok.token,
        server_id: st.core.server_id(),
    }
}

/// `Set-Cookie` lines onto a response.
pub(crate) fn with_cookies(mut r: Response, lines: [String; 2]) -> Response {
    for l in lines {
        if let Ok(v) = axum::http::HeaderValue::from_str(&l) {
            r.headers_mut().append(axum::http::header::SET_COOKIE, v);
        }
    }
    r
}

/// The device of a sign-in as the client describes itself; what it leaves out gets a plain name.
fn sign_in_client(
    client: Option<String>,
    device: Option<String>,
    device_id: Option<String>,
    version: Option<String>,
) -> ClientAuth {
    ClientAuth {
        client: client.unwrap_or_else(|| "Swiftly".into()),
        device: device.unwrap_or_else(|| "Unknown device".into()),
        device_id: device_id.unwrap_or_default(),
        version: version.unwrap_or_default(),
        token: None,
    }
}

/// Sign in. A browser that sends `X-Swiftly-Session: cookie` also gets the HttpOnly session cookie and the
/// CSRF cookie (SEC-S10) and keeps no token itself; apps ignore this and use the token in the answer.
pub async fn login(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    WantsCookie(web): WantsCookie,
    Secure(secure): Secure,
    V1Json(req): V1Json<w::LoginRequest>,
) -> Result<Response, ApiError> {
    let client = sign_in_client(
        req.client,
        req.device_name,
        req.device_id,
        req.client_version,
    );
    let place = peer.place();
    let (ip, local) = (peer.key, peer.local);
    let ok = blocking(&st.core, move |c| {
        let req = LoginRequest {
            username: req.username,
            password: req.password,
            client,
            ip,
            local,
        };
        c.login_from(req, place)
    })
    .await?;
    let token = ok.token.expose().to_owned();
    let res = Json(login_response(&st, ok)).into_response();
    Ok(if web {
        with_cookies(res, crate::cookie::set_cookies(&token, secure))
    } else {
        res
    })
}

/// Turns the token of an existing sign-in (Quick Connect, an app link) into the web session cookie.
pub async fn start_session(a: Authed, Secure(secure): Secure) -> Response {
    with_cookies(
        StatusCode::NO_CONTENT.into_response(),
        crate::cookie::set_cookies(&a.token, secure),
    )
}

/// Ends this sign-in (the device is revoked) and clears the cookies.
pub async fn logout(
    State(st): State<V1State>,
    a: Authed,
    Secure(secure): Secure,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.logout(&s)).await?;
    Ok(with_cookies(
        StatusCode::NO_CONTENT.into_response(),
        crate::cookie::clear_cookies(secure),
    ))
}

/// First-run setup (SECURITY.md 2.17): only while no admin exists, and ALWAYS with the setup
/// token (also from LOCAL: a LAN device, a web page in a LAN browser or an unlisted reverse
/// proxy must not be able to claim the server). The token lives in `<config>/setup-token`.
pub async fn setup(
    State(st): State<V1State>,
    _open: SetupOpen,
    PeerInfo(peer): PeerInfo,
    headers: HeaderMap,
    V1Json(req): V1Json<w::SetupRequest>,
) -> Result<(StatusCode, Json<w::LoginResponse>), ApiError> {
    let given = headers
        .get("x-swiftly-setup-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ok = st
        .setup_token
        .as_deref()
        .is_some_and(|t| blake3::hash(t.as_bytes()) == blake3::hash(given.as_bytes()));
    if !ok {
        return Err(ApiError(EngineError::Forbidden));
    }
    let client = sign_in_client(
        req.client,
        req.device_name,
        req.device_id,
        req.client_version,
    );
    let (name, pass) = (req.username, req.password);
    let (ip, local) = (peer.key, peer.local);
    let ok = blocking(&st.core, move |c| {
        let user = c.create_first_admin(&name, pass.expose())?;
        // The wizard stays open for this admin until `POST /setup/complete` (a reload resumes), also when the sign-in below
        // fails or its answer gets lost.
        let _ = c.set_setup_pending(true);
        c.login(LoginRequest {
            username: user.name,
            password: Some(pass),
            client,
            ip,
            local,
        })
    })
    .await?;
    // The token file has done its job.
    if let Some(f) = &st.setup_token_file {
        let _ = tokio::fs::remove_file(f.as_ref()).await;
        // Its note says both files go when setup is done (`setup_token::README_NAME` in engine-server).
        let _ = tokio::fs::remove_file(f.with_file_name("README-FIRST.txt")).await;
    }
    Ok((StatusCode::CREATED, Json(login_response(&st, ok))))
}

pub async fn libraries(
    State(st): State<V1State>,
    a: Authed,
) -> Result<Json<w::LibraryList>, ApiError> {
    let s = a.session;
    let libs = blocking(&st.core, move |c| c.views(&s)).await?;
    Ok(Json(w::LibraryList {
        libraries: libs.iter().map(map::library).collect(),
    }))
}

pub async fn scan_library(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        c.library_for(&s, id).map(|_| ())
    })
    .await?;
    st.scan.trigger(id);
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"accepted": true})),
    )
        .into_response())
}

const MAX_ITEMS: u32 = 500;
const MAX_START: u32 = 10_000_000;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ItemsParams {
    library_id: Option<Id>,
    parent_id: Option<Id>,
    /// Comma separated kinds, e.g. `movie,series`.
    kind: Option<String>,
    search: Option<String>,
    recursive: Option<bool>,
    /// `true`: only what the signed-in user put on the watchlist.
    favorite: Option<bool>,
    /// The members of this collection (box set); `kind`, `library_id` and `parent_id` are ignored,
    /// `sort`, `order`, `begun` and `played` refused.
    collection: Option<Id>,
    /// Comma separated genre names (any of them matches).
    genre: Option<String>,
    /// `true`: only what this person has started and not finished (a series: an episode started or
    /// watched, another one still open).
    begun: Option<bool>,
    /// `false`: only what this person has not watched, `true`: only what they have (a series: every
    /// episode).
    played: Option<bool>,
    /// `uhd`: only titles with a file in 4K (a series: one episode is enough).
    resolution: Option<String>,
    /// Language codes of the sound separated by commas, every spelling (`de,deu,ger`): only titles with such a track
    /// (a series: one episode is enough).
    audio: Option<String>,
    /// `name`, `latest` (added; with `favorite`: marked), `rating`, `year`, `watched` (by this person; a series: any
    /// of its episodes) or `random`; absent: the order that fits the list.
    sort: Option<String>,
    /// For `sort=random`: the same number gives the same order. Absent: a new one, which `nextCursor` carries on.
    seed: Option<u32>,
    /// `asc` or `desc`; absent: names from A, everything else from the newest or best.
    order: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

fn wanted_order(p: &ItemsParams, seed: u32) -> Result<Vec<(SortField, SortOrder)>, ApiError> {
    let (sort, order) = (p.sort.as_deref(), p.order.as_deref());
    list_rule::named_order(sort, order, p.favorite == Some(true), seed).map_err(ApiError)
}

/// The names of a comma separated `genre` parameter.
fn genre_names(g: &Option<String>) -> Result<Vec<String>, ApiError> {
    list_rule::genre_names(g.as_deref()).map_err(ApiError)
}

fn offset_cursor(c: &str) -> Option<u32> {
    c.strip_prefix('o')?
        .parse()
        .ok()
        .filter(|n| *n <= MAX_START)
}

pub async fn items(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<ItemsParams>,
) -> Result<Json<w::ItemPage>, ApiError> {
    // A random order goes on with the number of its first page: `o100r1f`.
    let random = p.sort.as_deref() == Some("random");
    let (at, kept) = match p.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(c) if random => match c.split_once('r') {
            Some((at, seed)) => (
                Some(at),
                Some(u32::from_str_radix(seed, 16).map_err(|_| invalid("cursor is not valid"))?),
            ),
            None => return Err(invalid("cursor is not valid")),
        },
        c => (c, None),
    };
    let start = at.map_or(Ok(0), |c| {
        offset_cursor(c).ok_or_else(|| invalid("cursor is not valid"))
    })?;
    let seed = kept.or(p.seed).unwrap_or_else(rand::random);
    let resolutions = list_rule::resolutions(p.resolution.as_deref()).map_err(ApiError)?;
    let audio = list_rule::audio_codes(p.audio.as_deref()).map_err(ApiError)?;
    let limit = p.limit.unwrap_or(100).clamp(1, MAX_ITEMS);
    let mut kinds = Vec::new();
    for k in p
        .kind
        .iter()
        .flat_map(|k| k.split(','))
        .filter(|k| !k.is_empty())
    {
        kinds.push(ItemKind::from_str(k).map_err(|_| invalid("unknown kind"))?);
    }
    if p.search.as_ref().is_some_and(|s| s.chars().count() > 200) {
        return Err(invalid("search is too long"));
    }
    let sort = wanted_order(&p, seed)?;
    if let Some(collection) = p.collection {
        // A collection has its own order and is always whole.
        if !sort.is_empty()
            || p.begun.is_some()
            || p.played.is_some()
            || !resolutions.is_empty()
            || !audio.is_empty()
        {
            return Err(invalid(
                "sort, order, begun, played, resolution and audio do not go with collection",
            ));
        }
        let s = a.session;
        let page = blocking(&st.core, move |c| {
            c.collection_items(&s, collection, start, limit)
        })
        .await?;
        let total = page.total.unwrap_or(0);
        let got = u32::try_from(page.items.len()).unwrap_or(u32::MAX);
        let next = start.saturating_add(got);
        let more = got > 0 && u64::from(next) < total;
        return Ok(Json(w::ItemPage {
            items: page.items.iter().map(map::item_view).collect(),
            next_cursor: more.then(|| format!("o{next}")),
            total,
        }));
    }
    // The episodes of one season come in aired order with the specials that air in it.
    if let Some(season) = p.parent_id
        && !p.recursive.unwrap_or(false)
        && p.search.as_deref().is_none_or(str::is_empty)
        && p.favorite.is_none()
        && p.begun.is_none()
        && p.played.is_none()
        && resolutions.is_empty()
        && audio.is_empty()
        && sort.is_empty()
        && p.library_id.is_none()
        && (kinds.is_empty() || kinds == [ItemKind::Episode])
    {
        let s = a.session.clone();
        if let Some(all) = blocking(&st.core, move |c| c.season_episodes(&s, season)).await? {
            let total = all.len() as u64;
            let items: Vec<_> = all
                .iter()
                .skip(start as usize)
                .take(limit as usize)
                .map(map::item_view)
                .collect();
            let next = start.saturating_add(u32::try_from(items.len()).unwrap_or(u32::MAX));
            let more = !items.is_empty() && u64::from(next) < total;
            return Ok(Json(w::ItemPage {
                items,
                next_cursor: more.then(|| format!("o{next}")),
                total,
            }));
        }
    }
    let q = ItemQuery {
        library: p.library_id,
        parent: p.parent_id,
        kinds,
        recursive: p.recursive.unwrap_or(false),
        search: p.search.filter(|s| !s.is_empty()),
        is_favorite: p.favorite,
        is_resumable: p.begun,
        is_played: p.played,
        genres: genre_names(&p.genre)?,
        sort,
        filter: engine_domain::ItemFilter {
            resolutions,
            audio,
            ..Default::default()
        },
        start,
        limit,
        ..ItemQuery::default()
    };
    let s = a.session;
    let page = blocking(&st.core, move |c| c.items(&s, q)).await?;
    let total = page.total.unwrap_or(0);
    let got = u32::try_from(page.items.len()).unwrap_or(u32::MAX);
    let next = start.saturating_add(got);
    let more = got > 0 && u64::from(next) < total;
    Ok(Json(w::ItemPage {
        items: page.items.iter().map(map::item_view).collect(),
        next_cursor: more.then(|| {
            if random {
                format!("o{next}r{seed:x}")
            } else {
                format!("o{next}")
            }
        }),
        total,
    }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VideoGenreParams {
    library_id: Option<Id>,
    /// `movie` or `series`; both when absent.
    kind: Option<String>,
}

/// The genres of the films or series a person can see in one library, A to Z, with the number of titles each.
pub async fn video_genres(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<VideoGenreParams>,
) -> Result<Json<w::GenreList>, ApiError> {
    let kinds = match p.kind.as_deref() {
        None | Some("") => Vec::new(),
        Some("movie") => vec![ItemKind::Movie],
        Some("series") => vec![ItemKind::Series],
        Some(_) => return Err(invalid("kind must be movie or series")),
    };
    let q = ItemQuery {
        library: p.library_id,
        kinds,
        recursive: true,
        ..ItemQuery::default()
    };
    let s = a.session;
    let counts = blocking(&st.core, move |c| c.genre_counts(&s, q)).await?;
    Ok(Json(w::GenreList {
        genres: counts
            .into_iter()
            .map(|(name, count)| w::GenreCount { name, count })
            .collect(),
    }))
}

/// The A-Z strip of a list: the same filters as `GET /items` (kind, library, recursive, favorite, genre, begun,
/// played), one pass over the sort titles in list order, the letters from the vendored Player rule (`AlphabetIndex`:
/// articles, umlauts, "#"). Any order but by name from A is refused. Bounded: at most 40,000 titles are read.
pub async fn item_letters(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<ItemsParams>,
) -> Result<Json<w::LetterIndex>, ApiError> {
    let mut kinds = Vec::new();
    for k in p
        .kind
        .iter()
        .flat_map(|k| k.split(','))
        .filter(|k| !k.is_empty())
    {
        kinds.push(ItemKind::from_str(k).map_err(|_| invalid("unknown kind"))?);
    }
    let sort = wanted_order(&p, 0)?;
    if !sort.is_empty() && sort != [(SortField::SortName, SortOrder::Ascending)] {
        return Err(invalid("letters need the order by name from A"));
    }
    let q = ItemQuery {
        library: p.library_id,
        parent: p.parent_id,
        kinds,
        recursive: p.recursive.unwrap_or(false),
        is_favorite: p.favorite,
        is_resumable: p.begun,
        is_played: p.played,
        genres: genre_names(&p.genre)?,
        sort,
        limit: ItemQuery::MAX_LIMIT,
        ..ItemQuery::default()
    };
    let s = a.session;
    let titles = blocking(&st.core, move |c| c.listed_titles(&s, q, 40_000)).await?;
    let refs: Vec<(&str, Option<&str>)> = titles
        .iter()
        .map(|(t, s)| (t.as_str(), Some(s.as_str()).filter(|s| !s.is_empty())))
        .collect();
    let index = swiftly_rules::alphabet_index::AlphabetIndex::from_titles(&refs);
    Ok(Json(w::LetterIndex {
        shown: index.is_shown(),
        total: titles.len() as u64,
        entries: index
            .entries
            .iter()
            .map(|e| w::LetterEntry {
                letter: e.letter.clone(),
                first: e.first as u64,
            })
            .collect(),
    }))
}

pub async fn item(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::Item>, ApiError> {
    let s = a.session;
    let (v, collections, (genres, locked), road) = blocking(&st.core, move |c| {
        let v = c.item(&s, id)?;
        // Who looks at a title may play it soon: which of its files are one film is known by then.
        c.compare_files(&v.row);
        let collections = c.collections_of(&s, id)?;
        let state = c.edit_state(&s, id)?;
        let road: Vec<(Id, Vec<u32>, i64)> = v
            .row
            .files
            .iter()
            .filter_map(|f| c.optimized_info(f.id).map(|(l, at)| (f.id, l, at)))
            .collect();
        Ok((v, collections, state, road))
    })
    .await?;
    let mut out = map::item_detail(&v);
    for f in &mut out.files {
        f.optimized = road
            .iter()
            .find(|(id, ..)| *id == f.id)
            .map(|(_, levels, at)| w::OptimizedInfo {
                levels: levels.clone(),
                ready_at: *at,
            });
    }
    if out.genres.is_empty() {
        out.genres = genres;
    }
    out.locked_fields = locked;
    out.collections = collections
        .into_iter()
        .map(|(id, title)| w::CollectionRef { id, title })
        .collect();
    Ok(Json(out))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimilarParams {
    limit: Option<u32>,
}

/// Titles like this one, best first (shared genres, studios, cast, close year); one page, no cursor.
pub async fn item_similar(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Query(p): V1Query<SimilarParams>,
) -> Result<Json<w::ItemPage>, ApiError> {
    let limit = p.limit.unwrap_or(18).clamp(1, 50);
    let s = a.session;
    let items = blocking(&st.core, move |c| c.similar(&s, id, limit)).await?;
    Ok(Json(w::ItemPage {
        total: items.len() as u64,
        items: items.iter().map(map::item_view).collect(),
        next_cursor: None,
    }))
}

/// Where a series goes on for this person, or what follows the episode that is playing. One rule for
/// every page and app (`engine-core/src/next.rs`).
pub async fn item_next(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::NextEpisode>, ApiError> {
    let s = a.session;
    let next = blocking(&st.core, move |c| {
        if c.item_row(&s, id)?.kind != ItemKind::Series {
            return Ok(w::NextEpisode {
                episode: c.episode_next(&s, id)?.as_ref().map(map::item_view),
                mode: None,
                season: Vec::new(),
            });
        }
        let next = c.series_next(&s, id)?;
        Ok(w::NextEpisode {
            episode: next.as_ref().map(|n| map::item_view(&n.episode)),
            mode: next.as_ref().map(|n| match n.mode {
                engine_core::NextMode::Start => w::NextMode::Start,
                engine_core::NextMode::Resume => w::NextMode::Resume,
                engine_core::NextMode::Next => w::NextMode::Next,
            }),
            season: next
                .map(|n| n.season.iter().map(map::item_view).collect())
                .unwrap_or_default(),
        })
    })
    .await?;
    Ok(Json(next))
}

/// Trailers, featurettes and other extras of a movie or series, trailers first.
pub async fn item_extras(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::ExtraList>, ApiError> {
    let s = a.session;
    let views = blocking(&st.core, move |c| c.extras(&s, id)).await?;
    Ok(Json(w::ExtraList {
        items: views.iter().map(map::extra).collect(),
    }))
}

/// The EXIF summary of a photo: date taken, camera, orientation and pixel size.
pub async fn item_photo(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::PhotoInfo>, ApiError> {
    let s = a.session;
    let (row, x) = blocking(&st.core, move |c| c.photo_info(&s, id)).await?;
    Ok(Json(w::PhotoInfo {
        id: row.id,
        title: row.title,
        album_id: row.parent_id,
        taken_at: x.taken_ms,
        camera_make: x.make,
        camera_model: x.model,
        orientation: x.orientation,
        width: x.width,
        height: x.height,
        exposure_time: x.exposure_time,
        focal_length: x.focal_length,
        aperture: x.aperture,
        iso: x.iso,
        latitude: x.latitude.zip(x.longitude).map(|p| p.0),
        longitude: x.latitude.zip(x.longitude).map(|p| p.1),
    }))
}

pub async fn item_people(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::PeoplePage>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.item(&s, id)).await?;
    let people = v
        .people
        .iter()
        .map(|p| w::Person {
            id: p.person_id,
            name: p.name.clone(),
            kind: p.kind.clone(),
            role: p.role.clone(),
            image_tag: v.person_tags.get(&p.person_id).cloned(),
        })
        .collect();
    Ok(Json(w::PeoplePage { people }))
}

pub async fn person(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::PersonDetail>, ApiError> {
    let s = a.session;
    let (row, items, tag) = blocking(&st.core, move |c| {
        let (row, items) = c.person(&s, id)?;
        let tag = c.image(id, &["primary"], 0).ok().map(|i| i.tag);
        Ok((row, items, tag))
    })
    .await?;
    Ok(Json(w::PersonDetail {
        id: row.id,
        name: row.name,
        overview: row.overview,
        birth_date: row.birth_date,
        image_tag: tag,
        tmdb_id: row.tmdb_id,
        credits: items.iter().map(map::item_view).collect(),
    }))
}

#[derive(Deserialize, Default)]
pub struct SyncParams {
    /// `since` is the documented name; `cursor` stays accepted (older clients).
    #[serde(alias = "cursor")]
    since: Option<String>,
    limit: Option<u32>,
}

pub async fn sync(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<SyncParams>,
) -> Result<Json<w::SyncPage>, ApiError> {
    let since = match p.since.as_deref() {
        None | Some("") => None,
        Some(c) => Some(map::parse_cursor(c).ok_or_else(|| invalid("cursor is not valid"))?),
    };
    let limit = p.limit.unwrap_or(500).clamp(1, 1000);
    let s = a.session;
    let b = blocking(&st.core, move |c| c.sync(&s, since, limit)).await?;
    Ok(Json(w::SyncPage {
        changes: b.changes.iter().filter_map(map::change).collect(),
        cursor: map::cursor_to_string(b.next),
        has_more: b.has_more,
    }))
}

fn user_data_of(v: &engine_core::ItemView) -> w::UserData {
    let mut d = v.data.as_ref().map_or(
        w::UserData {
            played: false,
            play_count: 0,
            position_ms: 0,
            position_file_id: None,
            is_favorite: false,
            last_played_at: None,
            unplayed_count: None,
            rating: None,
        },
        map::user_data,
    );
    d.unplayed_count = v.unplayed;
    d.played |= v.all_played();
    d
}

pub async fn user_data_get(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::UserData>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.user_data_of(&s, id)).await?;
    Ok(Json(user_data_of(&v)))
}

pub async fn user_data_patch(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(p): V1Json<w::UserDataPatch>,
) -> Result<Json<w::UserData>, ApiError> {
    if p.position_ms.is_some_and(|v| v < 0) {
        return Err(invalid("positionMs must not be negative"));
    }
    let s = a.session;
    let patch = engine_core::DataPatch {
        played: p.played,
        is_favorite: p.is_favorite,
        position_ms: p.position_ms,
        dismissed: p.dismissed,
        rating: p.rating,
        ..engine_core::DataPatch::default()
    };
    let v = blocking(&st.core, move |c| c.patch_user_data(&s, id, patch)).await?;
    Ok(Json(user_data_of(&v)))
}

#[derive(serde::Deserialize)]
pub struct DownloadParams {
    /// One of the title's files; absent: the one it plays.
    file: Option<Id>,
}

/// `GET /items/{id}/download`: the file as it lies on the disk, for the downloads of the browser. Needs the
/// right to download. A broken download goes on with `Range`.
pub async fn item_download(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Query(q): V1Query<DownloadParams>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    use axum::http::header;
    let s = a.session;
    if !s.user.policy.enable_content_downloading {
        return Err(ApiError(EngineError::Forbidden));
    }
    let get = |n: header::HeaderName| {
        let v = headers.get(n)?.to_str().ok()?;
        Some(v.to_owned())
    };
    let (range, known) = (get(header::RANGE), get(header::IF_NONE_MATCH));
    let opts = engine_api_jellyfin::StreamOpts {
        if_range: get(header::IF_RANGE),
        download: true,
    };
    let plan = blocking(&st.core, move |c| {
        c.stream(&s, id, q.file, range.as_deref(), known.as_deref())
    })
    .await?;
    Ok(engine_api_jellyfin::stream_response_with(plan, &opts).await?)
}

#[allow(clippy::too_many_arguments)] // axum extractors, one per argument
pub async fn home(
    State(st): State<V1State>,
    a: Authed,
    svc: Option<axum::Extension<engine_requests::Requests>>,
    proxy: Option<axum::Extension<crate::SeerrProxyOn>>,
    on: Option<axum::Extension<crate::MusicOn>>,
    music: Option<axum::Extension<engine_requests::MusicRequests>>,
    cat: Option<
        axum::Extension<std::sync::Arc<dyn engine_domain::music_requests::NewReleaseCatalog>>,
    >,
    top: Option<
        axum::Extension<std::sync::Arc<dyn engine_domain::music_requests::TopArtistCatalog>>,
    >,
    simkl: Option<axum::Extension<engine_scrobble::simkl::Simkl>>,
    headers: axum::http::HeaderMap,
    V1Query(p): V1Query<HomeParams>,
) -> Result<Json<w::Home>, ApiError> {
    let de = crate::discover::wants_german(&headers);
    let music = crate::discover::MusicSide::new(&on, music, cat, top);
    if let Some(axum::Extension(k)) = simkl {
        k.opened(a.session.user.id);
    }
    let s = a.session.clone();
    let limit = p.limit.unwrap_or(20);
    let rows = p.discover.unwrap_or(true);
    // Side by side: the rows to request may wait for TMDB, the library does not wait for them.
    let ((discover, requests), h) = tokio::join!(
        crate::discover::home_fields(&st, &a, svc, proxy, music, de, rows),
        blocking(&st.core, move |c| c.home(&s, limit))
    );
    let h = h?;
    let series = map::series_of_episodes(h.continue_watching.iter().chain(&h.next_up), &h.series);
    let items = |v: &[engine_core::ItemView]| v.iter().map(map::item_view).collect::<Vec<_>>();
    Ok(Json(w::Home {
        continue_watching: items(&h.continue_watching),
        next_up: items(&h.next_up),
        latest: h
            .latest
            .iter()
            .map(|(lib, v)| w::LatestRow {
                library_id: lib.id,
                name: lib.name.clone(),
                items: items(v),
            })
            .collect(),
        discover,
        requests,
        series,
        because: h.because.as_ref().map(|b| w::HomeBecause {
            id: b.of.row.id,
            title: b.of.row.title.clone(),
            items: items(&b.items),
        }),
    }))
}

#[derive(Deserialize, Default)]
pub struct HomeParams {
    limit: Option<u32>,
    /// `false` leaves out `discover`, which may take up to two seconds while TMDB is slow.
    discover: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LatestParams {
    library_id: Option<Id>,
    limit: Option<u32>,
    group_items: Option<bool>,
}

/// Recently added like Jellyfin's `/Items/Latest`: the newest movies and episodes, newest file date first, across
/// libraries or in one. `groupItems` (default true) shows an episode run once, as its series.
pub async fn items_latest(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<LatestParams>,
) -> Result<Json<w::LatestPage>, ApiError> {
    let s = a.session;
    let (lib, limit, group) = (
        p.library_id,
        p.limit.unwrap_or(20),
        p.group_items.unwrap_or(true),
    );
    let v = blocking(&st.core, move |c| c.latest_ex(&s, lib, limit, group)).await?;
    Ok(Json(w::LatestPage {
        items: v.iter().map(map::item_view).collect(),
    }))
}
