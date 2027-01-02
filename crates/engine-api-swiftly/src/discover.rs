//! Discover rows of the built-in requests: the rows an admin set up, their titles, and the
//! `discover` / `requests` fields of `/home`. Every decision (which rows, which mark, who may see
//! what) is made in `engine-requests` and `engine-core`; this file only maps.

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use engine_api_seerr::own_parts;
use engine_core::requests_switch::RequestBackend;
use engine_domain::EngineError;
use engine_domain::music_requests::{MusicRequestFilter, NewReleaseCatalog, TopArtistCatalog};
use engine_domain::requests::RequestKind;
use engine_domain::requests::{RequestFilter, RequestState};
use engine_requests::{
    Actor, ItemStatus, MusicRequests, Requests, RowItem, RowKind, Slider, status_of,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use swiftly_proto::v1 as w;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::requests_switch::sources;
use crate::{Entry, V1State, blocking, map};

type Svc = Extension<Requests>;
type OptSvc = Option<Extension<Requests>>;
type Proxy = Option<Extension<crate::SeerrProxyOn>>;
type MusicSvc = Option<Extension<MusicRequests>>;
type MusicCat = Option<Extension<Arc<dyn NewReleaseCatalog>>>;
type Music = Option<Extension<crate::MusicOn>>;
type TopCat = Option<Extension<Arc<dyn TopArtistCatalog>>>;

/// What the music rows need: the music request service and the new-release source. Without the
/// service, or while music requests are off or nothing is connected, or for a viewer who may not ask
/// for music, the music rows do not exist. They also wait for the music switch: without it an administrator has no place to
/// switch them off.
#[derive(Clone, Default)]
pub(crate) struct MusicSide {
    svc: Option<MusicRequests>,
    cat: Option<Arc<dyn NewReleaseCatalog>>,
    top: Option<Arc<dyn TopArtistCatalog>>,
}

impl MusicSide {
    pub(crate) fn new(on: &Music, svc: MusicSvc, cat: MusicCat, top: TopCat) -> Self {
        Self::always(svc.filter(|_| on.is_some()), cat, top)
    }

    /// For the pages of music itself: there with any connected service.
    fn always(svc: MusicSvc, cat: MusicCat, top: TopCat) -> Self {
        MusicSide {
            svc: svc.map(|Extension(s)| s),
            cat: cat.map(|Extension(c)| c),
            top: top.map(|Extension(c)| c),
        }
    }

    /// Music requests are switched on and `who` can ask for music now.
    async fn open_for(&self, who: Actor) -> bool {
        let Some(svc) = self.svc.clone() else {
            return false;
        };
        tokio::task::spawn_blocking(move || svc.may_ask(&who).unwrap_or(false))
            .await
            .unwrap_or(false)
    }
}
type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    use axum::routing::get;
    vec![
        ("/discover/rows", &["GET"], get(rows)),
        ("/discover/rows/{id}", &["GET"], get(row)),
        ("/discover/services", &["GET"], get(services)),
        ("/music/discover/top-artists", &["GET"], get(top_artists)),
        (
            "/admin/discover",
            &["GET", "PATCH"],
            get(settings)
                .patch(set_settings)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        ),
    ]
}

fn actor(a: &Authed) -> Actor {
    Actor {
        id: a.session.user.id,
        admin: a.session.user.policy.is_administrator && !a.session.device.pin_login,
    }
}

async fn blk<T: Send + 'static>(
    svc: &Requests,
    f: impl FnOnce(&Requests) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let svc = svc.clone();
    tokio::task::spawn_blocking(move || f(&svc))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

fn status(s: ItemStatus) -> w::DiscoverStatus {
    match s {
        ItemStatus::None => w::DiscoverStatus::None,
        ItemStatus::Requested => w::DiscoverStatus::Requested,
        ItemStatus::Pending => w::DiscoverStatus::Pending,
        ItemStatus::Available => w::DiscoverStatus::Available,
        ItemStatus::Partial => w::DiscoverStatus::Partial,
    }
}

fn item_of(r: RowItem) -> w::DiscoverItem {
    w::DiscoverItem {
        tmdb_id: Some(r.tmdb_id),
        mbid: None,
        artist: None,
        cover_url: None,
        kind: r.kind.as_str().to_owned(),
        title: r.title,
        year: r.year,
        release_date: r.release_date,
        poster: r.poster,
        backdrop: r.backdrop,
        image: None,
        status: status(r.status),
        in_library_item_id: r.in_library_item_id,
        request_id: r.request_id,
        not_out: r.not_out.map(|n| w::NotOut { on: n.on }),
        on_watchlist: r.on_watchlist.then_some(true),
    }
}

/// The client asks for German (`Accept-Language` starts with `de`, or no header at all).
pub(crate) fn wants_german(h: &axum::http::HeaderMap) -> bool {
    h.get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_none_or(|first| first.trim().to_ascii_lowercase().starts_with("de"))
}

/// A readable name for a default row. Apps that know `titleKey` write their own text; older apps
/// show this one, so a row never comes without a heading.
fn default_title(s: &Slider, de: bool) -> String {
    use RequestKind::{Movie, Tv};
    let t = match (s.kind, s.media, de) {
        (RowKind::Trending, _, true) => "Gerade beliebt",
        (RowKind::Trending, _, false) => "Trending",
        (RowKind::Popular, Some(Movie), true) => "Beliebte Filme",
        (RowKind::Popular, Some(Movie), false) => "Popular movies",
        (RowKind::Popular, Some(Tv), true) => "Beliebte Serien",
        (RowKind::Popular, Some(Tv), false) => "Popular shows",
        (RowKind::Popular, None, true) => "Beliebt",
        (RowKind::Popular, None, false) => "Popular",
        (RowKind::Upcoming, Some(Movie), true) => "Bald im Kino",
        (RowKind::Upcoming, Some(Movie), false) => "Upcoming movies",
        (RowKind::Upcoming, Some(Tv), true) => "Bald neue Serien",
        (RowKind::Upcoming, Some(Tv), false) => "Upcoming shows",
        (RowKind::Upcoming, None, true) => "Demnächst",
        (RowKind::Upcoming, None, false) => "Upcoming",
        (RowKind::Genre, _, _) => "Genre",
        (RowKind::Studio, _, _) => "Studio",
        (RowKind::Network, _, true) => "Sender",
        (RowKind::Network, _, false) => "Network",
        (RowKind::Keyword, _, true) => "Stichwort",
        (RowKind::Keyword, _, false) => "Keyword",
        (RowKind::Language, _, true) => "Sprache",
        (RowKind::Language, _, false) => "Language",
        (RowKind::RecentlyRequested, _, true) => "Zuletzt angefragt",
        (RowKind::RecentlyRequested, _, false) => "Recently requested",
        (RowKind::RecentlyAdded, _, true) => "Neu hinzugefügt",
        (RowKind::RecentlyAdded, _, false) => "Recently added",
        (RowKind::NewAlbums, _, true) => "Neue Alben",
        (RowKind::NewAlbums, _, false) => "New albums",
        (RowKind::TopArtists, _, true) => "Beliebte Künstler",
        (RowKind::TopArtists, _, false) => "Popular artists",
    };
    t.to_owned()
}

fn row_head(s: &Slider, de: bool) -> w::DiscoverRow {
    w::DiscoverRow {
        id: s.id(),
        title: Some(s.title.clone().unwrap_or_else(|| default_title(s, de))),
        title_key: s.title.is_none().then(|| s.id()),
        kind: s.kind.as_str().to_owned(),
        media: s.media.map(|m| m.as_str().to_owned()),
        items: None,
        next_page: None,
        edition: None,
    }
}

/// The tiles of one page of a row, and where it goes on.
/// Titles, the page after them, and the edition they belong to.
type Tiles = (Vec<w::DiscoverItem>, Option<u32>, Option<i64>);

/// Newest library titles that can be shown as tiles (movies and series), `page` of 20.
async fn library_items(
    st: &V1State,
    session: &engine_core::Session,
    page: u32,
) -> Result<Tiles, ApiError> {
    const PAGE: usize = 20;
    const LAST: usize = 25;
    let page = page.clamp(1, LAST as u32) as usize;
    let s = session.clone();
    let views = blocking(&st.core, move |c| c.latest(&s, None, (PAGE * page) as u32)).await?;
    let more = views.len() == PAGE * page && page < LAST;
    let items = views
        .iter()
        .map(map::item_view)
        .filter(|i| matches!(i.kind, w::ItemKind::Movie | w::ItemKind::Series))
        .skip(PAGE * (page - 1))
        .take(PAGE)
        .map(|i| w::DiscoverItem {
            tmdb_id: i.provider_ids.get("tmdb").and_then(|v| v.parse().ok()),
            mbid: None,
            artist: None,
            cover_url: None,
            kind: if i.kind == w::ItemKind::Movie {
                "movie"
            } else {
                "tv"
            }
            .to_owned(),
            title: i.title,
            year: i.year,
            release_date: None,
            poster: None,
            backdrop: None,
            image: i.image,
            status: w::DiscoverStatus::Available,
            in_library_item_id: Some(i.id.to_string()),
            request_id: None,
            not_out: None,
            on_watchlist: None,
        })
        .collect();
    Ok((items, more.then_some(page as u32 + 1), None))
}

/// "Neue Alben": new albums of the library's artists, each marked by the viewer's own music
/// request for it (a request that exists shows as requested, never as a second button).
async fn music_items(
    st: &V1State,
    session: &engine_core::Session,
    music: &MusicSide,
    who: Actor,
    de: bool,
    page: u32,
    kind: RowKind,
) -> Result<Vec<w::DiscoverItem>, ApiError> {
    let Some(svc) = music.svc.clone() else {
        return Ok(Vec::new());
    };
    // One outside answer per row; there is no second page.
    if page > 1 || !music.open_for(who).await {
        return Ok(Vec::new());
    }
    if kind == RowKind::TopArtists {
        return top_artist_items(st, session, music, svc, who, de).await;
    }
    let row = crate::music_api::new_release_row(st, session.clone(), music.cat.clone(), de, 90, 20)
        .await?;
    let mine = blk_music(svc, move |s| {
        s.list(
            &who,
            MusicRequestFilter {
                user: Some(who.id),
                state: None,
                limit: 100,
                offset: 0,
                no_groups: true,
            },
        )
    })
    .await
    .unwrap_or_default();
    Ok(row
        .items
        .into_iter()
        .map(|r| {
            let state = mine.iter().find(|m| m.mbid == r.mbid).map(|m| m.state);
            w::DiscoverItem {
                tmdb_id: None,
                year: r.released_on.get(..4).and_then(|y| y.parse().ok()),
                release_date: engine_domain::requests::iso_date(&r.released_on),
                mbid: Some(r.mbid),
                artist: r.artist,
                cover_url: Some(r.cover_url),
                kind: "album".to_owned(),
                title: r.title,
                poster: None,
                backdrop: None,
                image: None,
                status: status(status_of(false, state)),
                in_library_item_id: None,
                request_id: None,
                not_out: None,
                on_watchlist: None,
            }
        })
        .collect())
}

/// "Beliebte Künstler": an artist the library holds shows as available, one the viewer asked for
/// shows its request, the rest can be asked for (an artist request, the Lidarr path).
async fn top_artist_items(
    st: &V1State,
    session: &engine_core::Session,
    music: &MusicSide,
    svc: MusicRequests,
    who: Actor,
    de: bool,
) -> Result<Vec<w::DiscoverItem>, ApiError> {
    let row =
        crate::music_api::top_artist_row(st, session.clone(), music.top.clone(), de, 20).await;
    let mine = blk_music(svc, move |s| {
        s.list(
            &who,
            MusicRequestFilter {
                user: Some(who.id),
                state: None,
                limit: 100,
                offset: 0,
                no_groups: true,
            },
        )
    })
    .await
    .unwrap_or_default();
    Ok(row
        .items
        .into_iter()
        .map(|a| {
            let state = mine.iter().find(|m| m.mbid == a.mbid).map(|m| m.state);
            w::DiscoverItem {
                tmdb_id: None,
                year: None,
                release_date: None,
                mbid: Some(a.mbid),
                artist: None,
                cover_url: None,
                kind: "artist".to_owned(),
                title: a.name,
                poster: None,
                backdrop: None,
                image: None,
                status: status(status_of(a.in_library, state)),
                in_library_item_id: None,
                request_id: None,
                not_out: None,
                on_watchlist: None,
            }
        })
        .collect())
}

async fn blk_music<T: Send + 'static>(
    svc: MusicRequests,
    f: impl FnOnce(&MusicRequests) -> engine_domain::Result<T> + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(move || f(&svc).ok())
        .await
        .ok()
        .flatten()
}

/// The titles of one row for one user: age limit applied, and a library link only for items the
/// user may open.
#[allow(clippy::too_many_arguments)] // one row's whole context
async fn items_of(
    st: V1State,
    session: engine_core::Session,
    svc: Requests,
    who: Actor,
    s: Slider,
    page: u32,
    service: Option<i64>,
    edition: Option<i64>,
    music: MusicSide,
    de: bool,
) -> Result<Tiles, ApiError> {
    if service.is_some() && s.kind != RowKind::Popular {
        return Err(ApiError(EngineError::invalid(
            "service",
            "only a popular row has services",
        )));
    }
    if s.kind.is_music_row() {
        let items = music_items(&st, &session, &music, who, de, page, s.kind).await?;
        return Ok((items, None, None));
    }
    if s.kind.is_library_row() {
        return library_items(&st, &session, page).await;
    }
    let policy = session.user.policy.clone();
    let found = svc
        .row_page(&who, &policy, &s, page, service, edition)
        .await?;
    let mut items: Vec<w::DiscoverItem> = found.items.into_iter().map(item_of).collect();
    let ids: Vec<Option<engine_domain::Id>> = items
        .iter()
        .map(|i| i.in_library_item_id.as_deref().and_then(|v| v.parse().ok()))
        .collect();
    let closed_for = session.clone();
    let seen = blocking(&st.core, move |c| {
        Ok(ids
            .iter()
            .map(|id| id.is_some_and(|id| c.item(&session, id).is_ok()))
            .collect::<Vec<bool>>())
    })
    .await?;
    let title = |i: &w::DiscoverItem| {
        let kind = if i.kind == "tv" {
            RequestKind::Tv
        } else {
            RequestKind::Movie
        };
        i.tmdb_id.map(|id| (kind, id))
    };
    let mut unsure = Vec::new();
    for (i, ok) in items.iter_mut().zip(seen) {
        if !ok && i.in_library_item_id.take().is_some() {
            unsure.extend(title(i));
        }
    }
    // Another copy can lie where they may look; without one it is not here for them.
    let closed = crate::requests::closed_to(&st, &closed_for, &svc, unsure).await?;
    for i in &mut items {
        if title(i).is_some_and(|t| closed.contains(&t))
            && matches!(
                i.status,
                w::DiscoverStatus::Available | w::DiscoverStatus::Partial
            )
        {
            i.status = w::DiscoverStatus::None;
            i.request_id = None;
        }
    }
    Ok((items, found.next_page, found.edition))
}

/// Rows exist only while the built-in requests answer (not while Seerr holds the requests).
async fn builtin_only(st: &V1State, svc: &Requests, proxy: bool) -> Result<(), ApiError> {
    let own = own_parts(svc);
    let b = blocking(&st.core, move |c| {
        Ok(c.request_sources(proxy, own).backend())
    })
    .await?;
    if b == RequestBackend::BuiltIn {
        Ok(())
    } else {
        Err(ApiError(EngineError::NotFound))
    }
}

#[allow(clippy::too_many_arguments)] // axum extractors, one per argument
async fn rows(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    proxy: Proxy,
    on: Music,
    music: MusicSvc,
    cat: MusicCat,
    top: TopCat,
    headers: axum::http::HeaderMap,
) -> Out {
    builtin_only(&st, &svc.0, proxy.is_some()).await?;
    let de = wants_german(&headers);
    let who = actor(&a);
    let mut list = blk(&svc.0, move |s| s.enabled_sliders(&who)).await?;
    if list.iter().any(|s| s.kind.is_music_row())
        && !MusicSide::new(&on, music, cat, top).open_for(who).await
    {
        list.retain(|s| !s.kind.is_music_row());
    }
    Ok(Json(
        json!({"rows": list.iter().map(|s| row_head(s, de)).collect::<Vec<_>>()}),
    ))
}

/// "Beliebte Künstler" for the music request page of the web: the same rule as the discover row
/// (music requests on, the viewer may ask for music, an admin has the row switched on). Anything
/// else, and any trouble with the source, is an empty row with `available: false`, never an error.
async fn top_artists(
    State(st): State<V1State>,
    a: Authed,
    svc: OptSvc,
    music: MusicSvc,
    top: TopCat,
    headers: axum::http::HeaderMap,
) -> Out {
    let de = wants_german(&headers);
    let who = actor(&a);
    let none = || ok(&crate::music_api::TopArtistRow::none(de));
    let Some(Extension(svc)) = svc else {
        return none();
    };
    let on = blk(&svc, move |s| {
        Ok(s.enabled_sliders(&who)?
            .iter()
            .any(|s| s.kind == RowKind::TopArtists))
    })
    .await
    .unwrap_or(false);
    let side = MusicSide::always(music, None, top);
    if !on || !side.open_for(who).await {
        return none();
    }
    ok(&crate::music_api::top_artist_row(&st, a.session.clone(), side.top.clone(), de, 20).await)
}

/// The streaming services a popular row can be narrowed to.
async fn services(State(st): State<V1State>, a: Authed, svc: Svc, proxy: Proxy) -> Out {
    builtin_only(&st, &svc.0, proxy.is_some()).await?;
    ok(&svc.0.services(&actor(&a)).await?)
}

/// A row's name; it is only compared with the configured rows, never used as a path.
#[derive(Deserialize)]
#[serde(transparent)]
struct RowId(String);

#[derive(Deserialize, Default)]
struct PageQuery {
    page: Option<u32>,
    /// A number of `GET /discover/services`; popular rows only.
    service: Option<i64>,
    /// The `edition` of the page before.
    edition: Option<i64>,
}

#[allow(clippy::too_many_arguments)] // axum extractors, one per argument
async fn row(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    proxy: Proxy,
    on: Music,
    music: MusicSvc,
    cat: MusicCat,
    top: TopCat,
    headers: axum::http::HeaderMap,
    V1Path(RowId(id)): V1Path<RowId>,
    V1Query(q): V1Query<PageQuery>,
) -> Out {
    builtin_only(&st, &svc.0, proxy.is_some()).await?;
    let who = actor(&a);
    let slider = blk(&svc.0, move |s| s.slider(&who, &id)).await?;
    let music = MusicSide::new(&on, music, cat, top);
    if slider.kind.is_music_row() && !music.open_for(who).await {
        return Err(ApiError(EngineError::NotFound));
    }
    let de = wants_german(&headers);
    let (items, next_page, edition) = items_of(
        st.clone(),
        a.session.clone(),
        svc.0.clone(),
        actor(&a),
        slider.clone(),
        q.page.unwrap_or(1),
        q.service,
        q.edition,
        music,
        de,
    )
    .await?;
    let mut head = row_head(&slider, de);
    head.items = Some(items);
    head.next_page = next_page;
    head.edition = edition;
    Ok(Json(
        serde_json::to_value(head).map_err(|e| ApiError(EngineError::Io(e.to_string())))?,
    ))
}

/// The `discover` and `requests` fields of `/home`. Never fails: TMDB trouble only leaves the
/// rows without titles.
pub(crate) async fn home_fields(
    st: &V1State,
    a: &Authed,
    svc: OptSvc,
    proxy: Proxy,
    music: MusicSide,
    de: bool,
    with_rows: bool,
) -> (Option<w::DiscoverHome>, Option<w::RequestsHome>) {
    let Some(Extension(svc)) = svc else {
        return (None, None);
    };
    let has_proxy = proxy.is_some();
    let src = sources(st, Some(Extension(svc.clone())), proxy).await;
    let on = blocking(&st.core, move |c| {
        Ok(c.requests_enabled(src) && src.backend() == RequestBackend::BuiltIn)
    })
    .await
    .unwrap_or(false);
    if !on || has_proxy {
        return (None, None);
    }
    let who = actor(a);
    let Ok(plan) = blk(&svc, move |s| {
        let can = s.rights(&who)?.can_request_any();
        let all = s.pending_all(&who)?;
        if !can {
            return Ok((false, 0, all, false, Vec::new()));
        }
        let pending = s
            .list(
                &who,
                RequestFilter {
                    user: Some(who.id),
                    state: Some(RequestState::Pending),
                    limit: 100,
                    offset: 0,
                },
            )?
            .len() as u32;
        Ok((
            true,
            pending,
            all,
            with_rows && s.discover_home_on()?,
            if with_rows {
                s.enabled_sliders(&who)?
            } else {
                Vec::new()
            },
        ))
    })
    .await
    else {
        return (None, None);
    };
    let (can, pending, pending_all, home_on, mut sliders) = plan;
    if sliders.iter().any(|s| s.kind.is_music_row()) && !music.open_for(who).await {
        sliders.retain(|s| !s.kind.is_music_row());
    }
    let requests = Some(w::RequestsHome {
        can_request: can,
        pending,
        pending_all,
    });
    if !can || !home_on || sliders.is_empty() {
        return (None, requests);
    }
    let mut rows: Vec<w::DiscoverRow> = sliders.iter().map(|s| row_head(s, de)).collect();
    // The home never waits on TMDB: the first rows are asked at once, and each task goes on
    // (and fills the cache) even when the home has stopped waiting after 300 ms: what is kept
    // answers well within that, anything else is there for the next home.
    let tasks: Vec<_> = sliders
        .iter()
        .take(3)
        .map(|s| {
            tokio::spawn(items_of(
                st.clone(),
                a.session.clone(),
                svc.clone(),
                who,
                s.clone(),
                1,
                None,
                None,
                music.clone(),
                de,
            ))
        })
        .collect();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
    for (i, t) in tasks.into_iter().enumerate() {
        if let Ok(Ok(Ok((items, ..)))) = tokio::time::timeout_at(deadline, t).await
            && !items.is_empty()
        {
            rows[i].items = Some(items);
            break;
        }
    }
    (
        Some(w::DiscoverHome {
            enabled: true,
            rows,
        }),
        requests,
    )
}

async fn settings(State(_st): State<V1State>, a: Authed, svc: Svc, music: Music) -> Out {
    let who = actor(&a);
    let mut v = blk(&svc.0, move |s| s.discover_settings(&who)).await?;
    if music.is_none() {
        v.sliders.retain(|s| !s.kind.is_music_row());
    }
    ok(&v)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingsPatch {
    home: Option<bool>,
    sliders: Option<Vec<Slider>>,
}

async fn set_settings(
    State(_st): State<V1State>,
    a: Authed,
    svc: Svc,
    music: Music,
    V1Json(mut b): V1Json<SettingsPatch>,
) -> Out {
    let (who, off) = (actor(&a), music.is_none());
    let mut v = blk(&svc.0, move |s| {
        // The admin did not see the music rows: they stay where they were stored.
        if off && let Some(list) = &mut b.sliders {
            list.retain(|s| !s.kind.is_music_row());
            let was = s.discover_settings(&who)?.sliders;
            for (at, row) in was.into_iter().enumerate() {
                if row.kind.is_music_row() {
                    list.insert(at.min(list.len()), row);
                }
            }
        }
        s.set_discover_settings(&who, b.home, b.sliders)
    })
    .await?;
    if off {
        v.sliders.retain(|s| !s.kind.is_music_row());
    }
    ok(&v)
}

fn ok<T: serde::Serialize>(v: &T) -> Out {
    Ok(Json(
        serde_json::to_value(v).map_err(|e| ApiError(EngineError::Io(e.to_string())))?,
    ))
}
