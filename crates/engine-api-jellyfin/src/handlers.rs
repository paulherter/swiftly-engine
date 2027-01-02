use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_core::tcswitch::{self, Decided};
use engine_core::transcode::{Aud, ClientProfile, PlayDecision, PlayMethod, Verdict, Vid};
use engine_core::{LoginOk, LoginRequest, ProgressKind, ProgressReport};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, SortField, SortOrder};
use serde_json::{Value, json};
use swiftly_proto::PlaybackErrorCode;
use swiftly_proto::auth::{AuthenticateUserByName, AuthenticationResult, SessionInfoDto};
use swiftly_proto::item::{BaseItemDto, QueryResult};
use swiftly_proto::media::{PlaybackInfoDto, PlaybackInfoResponse};
use swiftly_proto::playstate::{PlaybackProgressInfo, PlaybackStartInfo, PlaybackStopInfo};
use swiftly_proto::system::{PublicSystemInfo, SystemInfo};
use swiftly_proto::time::format_unix_ms;
use swiftly_proto::{JELLYFIN_COMPAT_LEVEL, JELLYFIN_PRODUCT_NAME, Ticks};

use crate::big::AuthedBig;
use crate::ci::{OriginalPath, PId, Q, Word, ci_json};
use crate::dto::{self, Fields};
use crate::error::{ApiError, bad_request};
use crate::extract::{Authed, Client, Peer};
use crate::filters;
use crate::{AppState, blocking};

type ApiResult<T> = Result<T, ApiError>;

// ---- system and anonymous ----

pub async fn health() -> &'static str {
    "Healthy"
}

pub async fn ping() -> &'static str {
    JELLYFIN_PRODUCT_NAME
}

fn public_info_for(st: &AppState, ua: &str) -> PublicSystemInfo {
    // The Kotlin SDK refuses servers below 12.0.0 (ARCHITECTURE.md 2.7).
    let version = if ua.contains("jellyfin-sdk-kotlin") {
        "12.4.0"
    } else {
        JELLYFIN_COMPAT_LEVEL
    };
    PublicSystemInfo {
        local_address: None,
        server_name: st.core.server_name(),
        version: version.to_owned(),
        product_name: JELLYFIN_PRODUCT_NAME.to_owned(),
        operating_system: None,
        id: st.core.server_id(),
        startup_wizard_completed: true,
    }
}

pub async fn public_info(State(st): State<AppState>, h: HeaderMap) -> Json<PublicSystemInfo> {
    let ua = h
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    Json(public_info_for(&st, ua))
}

pub async fn system_info(
    State(st): State<AppState>,
    _a: Authed,
    h: HeaderMap,
) -> ApiResult<Json<SystemInfo>> {
    let ua = h
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let public =
        serde_json::to_value(public_info_for(&st, ua)).map_err(|e| bad_request(&e.to_string()))?;
    let info = serde_json::from_value(public).map_err(|e| bad_request(&e.to_string()))?;
    Ok(Json(info))
}

pub async fn branding() -> Json<Value> {
    Json(json!({"SplashscreenEnabled": false}))
}

pub async fn branding_css() -> Response {
    ([(header::CONTENT_TYPE, "text/css")], "").into_response()
}

pub async fn public_users(
    State(st): State<AppState>,
    peer: Peer,
) -> ApiResult<Json<Vec<swiftly_proto::auth::UserDto>>> {
    let place = peer.place();
    let users = blocking(&st.core, move |c| {
        let users = c.public_users_from(place)?;
        Ok(users
            .iter()
            .map(|u| {
                let mut d = dto::user_dto_for(c, u);
                d.policy = None;
                d.configuration = None;
                d
            })
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(users))
}

// ---- login ----

/// Runs inside `blocking` (`public_user_id` and the avatar tag read SQLite and the file system).
fn auth_result(c: &engine_core::Core, ok: LoginOk, peer_key: &str) -> AuthenticationResult {
    let server = c.server_id();
    let now = c.now();
    let session = SessionInfoDto {
        id: ok.device.id.to_string(),
        user_id: c.public_user_id(ok.user.id),
        user_name: ok.user.name.clone(),
        client: ok.device.app.clone(),
        device_id: ok.device.device_id.clone(),
        device_name: ok.device.name.clone(),
        application_version: Some(ok.device.app_version.clone()),
        remote_end_point: Some(peer_key.to_owned()),
        last_activity_date: format_unix_ms(now),
        last_playback_check_in: format_unix_ms(now),
        has_custom_device_name: false,
        is_active: true,
        supports_media_control: false,
        supports_remote_control: false,
        server_id: server,
        playable_media_types: vec!["Audio".to_owned(), "Video".to_owned()],
        supported_commands: Vec::new(),
    };
    AuthenticationResult {
        user: dto::user_dto_seen_by(c, &ok.user, ok.is_admin()),
        session_info: Some(session),
        access_token: ok.token,
        server_id: server,
    }
}

pub async fn auth_by_name(
    State(st): State<AppState>,
    peer: Peer,
    Client(client): Client,
    body: Bytes,
) -> ApiResult<Json<AuthenticationResult>> {
    let req: AuthenticateUserByName = ci_json(&body, &["Username", "Pw"])?;
    let (ip, local, place) = (peer.key.clone(), peer.local, peer.place());
    let out = blocking(&st.core, move |c| {
        let app = client.client.clone();
        let req = LoginRequest {
            username: req.username,
            password: req.pw,
            client,
            ip: ip.clone(),
            local,
        };
        let ok = c.login_from(req, place)?;
        c.note_client_login(&app);
        Ok(auth_result(c, ok, &ip))
    })
    .await?;
    Ok(Json(out))
}

pub async fn logout(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| c.logout(&s)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn me(
    State(st): State<AppState>,
    a: Authed,
) -> ApiResult<Json<swiftly_proto::auth::UserDto>> {
    let s = a.session;
    let d = blocking(&st.core, move |c| {
        Ok(dto::user_dto_seen_by(c, &s.user, s.is_admin()))
    })
    .await?;
    Ok(Json(d))
}

pub async fn user(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<swiftly_proto::auth::UserDto>> {
    let s = a.session;
    let d = blocking(&st.core, move |c| {
        let u = c.user(&s, c.resolve_user(id))?;
        Ok(dto::user_dto_seen_by(c, &u, s.is_admin()))
    })
    .await?;
    Ok(Json(d))
}

// ---- Quick Connect ----

pub async fn qc_enabled(State(st): State<AppState>) -> Json<bool> {
    Json(st.core.quick_connect_enabled())
}

/// Jellyfin's answer while Quick Connect is switched off: 401 with this text.
fn qc_off(st: &AppState) -> Option<Response> {
    (!st.core.quick_connect_enabled())
        .then(|| (StatusCode::UNAUTHORIZED, "Quick connect is disabled").into_response())
}

fn qc_json(
    secret: &str,
    code: &str,
    authenticated: bool,
    c: &engine_auth::ClientAuth,
    now: i64,
) -> Value {
    json!({
        "Authenticated": authenticated,
        "Secret": secret,
        "Code": code,
        "DeviceId": c.device_id,
        "DeviceName": c.device,
        "AppName": c.client,
        "AppVersion": c.version,
        "DateAdded": format_unix_ms(now),
    })
}

pub async fn qc_initiate(
    State(st): State<AppState>,
    peer: Peer,
    Client(client): Client,
) -> ApiResult<Response> {
    if let Some(off) = qc_off(&st) {
        return Ok(off);
    }
    let ip = peer.key.clone();
    let local = peer.local;
    let c2 = client.clone();
    let p = blocking(&st.core, move |c| c.qc_initiate(&ip, local, &c2)).await?;
    Ok(Json(qc_json(
        p.secret.expose(),
        &p.code,
        false,
        &client,
        p.created_at,
    ))
    .into_response())
}

pub async fn qc_connect(
    State(st): State<AppState>,
    peer: Peer,
    Client(_): Client,
    q: Q,
) -> ApiResult<Response> {
    if let Some(off) = qc_off(&st) {
        return Ok(off);
    }
    let secret = q.get("secret").unwrap_or("").to_owned();
    let ip = peer.key.clone();
    let s2 = secret.clone();
    let (code, authenticated, requester) = blocking(&st.core, move |c| c.qc_poll(&ip, &s2)).await?;
    Ok(Json(qc_json(
        &secret,
        &code,
        authenticated,
        &requester,
        st.core.now(),
    ))
    .into_response())
}

pub async fn qc_authorize(State(st): State<AppState>, a: Authed) -> ApiResult<Response> {
    if let Some(off) = qc_off(&st) {
        return Ok(off);
    }
    let code = a.query.get("code").unwrap_or("").to_owned();
    let s = a.session;
    blocking(&st.core, move |c| c.qc_authorize(&s, &code)).await?;
    Ok(Json(true).into_response())
}

pub async fn auth_quick_connect(
    State(st): State<AppState>,
    peer: Peer,
    Client(client): Client,
    body: Bytes,
) -> ApiResult<Json<AuthenticationResult>> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Req {
        secret: String,
    }
    let req: Req = ci_json(&body, &["Secret"])?;
    let ip = peer.key.clone();
    let place = peer.place();
    let out = blocking(&st.core, move |c| {
        let ok = c.qc_login(&ip, place, &req.secret, &client)?;
        c.note_client_login(&client.client);
        Ok(auth_result(c, ok, &ip))
    })
    .await?;
    Ok(Json(out))
}

// ---- library ----

/// Jellyfin's sort name of an episode, a season and a track starts with its numbers, so
/// `SortBy=SortName` lists them in airing or album order; only `SortBy=Name` goes by the title.
fn numbers_before_titles(iq: &mut ItemQuery, q: &Q) {
    let numbered =
        |k: &ItemKind| matches!(k, ItemKind::Episode | ItemKind::Season | ItemKind::Track);
    if iq.kinds.is_empty()
        || !iq.kinds.iter().all(numbered)
        || q.list("sortby")
            .iter()
            .any(|s| s.eq_ignore_ascii_case("name"))
    {
        return;
    }
    if let Some(at) = iq.sort.iter().position(|(f, _)| *f == SortField::SortName)
        && !iq.sort.iter().any(|(f, _)| *f == SortField::TrackNumber)
    {
        iq.sort.insert(at, (SortField::TrackNumber, iq.sort[at].1));
    }
}

/// Music: the items under one artist or album (Finamp, Symfonium).
const MUSIC_PARENTS: [&str; 4] = [
    "albumids",
    "artistids",
    "albumartistids",
    "contributingartistids",
];

fn start_index(q: &Q) -> ApiResult<u32> {
    let start = q.u32("startindex")?.unwrap_or(0);
    if start > 10_000_000 {
        return Err(bad_request("StartIndex too large"));
    }
    Ok(start)
}

pub(crate) fn build_query(q: &Q) -> ApiResult<ItemQuery> {
    let mut iq = ItemQuery {
        parent: q.id("parentid")?,
        kinds: dto::item_kinds(&q.list("includeitemtypes")),
        recursive: q.bool("recursive").unwrap_or(false),
        ids: q.known_ids("ids"),
        search: q
            .get("searchterm")
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(200).collect()),
        genres: q.pipe_list("genres"),
        studios: q.pipe_list("studios"),
        person_ids: q.known_ids("personids"),
        years: q
            .list("years")
            .iter()
            .filter_map(|y| y.parse().ok())
            .collect(),
        is_played: q.bool("isplayed"),
        is_favorite: q.bool("isfavorite"),
        sort: filters::sorts(q),
        ..ItemQuery::default()
    };
    numbers_before_titles(&mut iq, q);
    // Box sets live in the "Collections" view: that view lists them all, and a library shows only
    // its own titles. Asking for box sets alone ignores the parent, as in Jellyfin.
    let collections = iq.parent == Some(dto::collections_view_id());
    if collections && iq.kinds.is_empty() {
        iq.kinds = vec![ItemKind::Collection];
    }
    if iq.parent == Some(dto::root_id()) || iq.kinds == [ItemKind::Collection] {
        iq.parent = None;
    } else if iq.parent.is_some() && iq.kinds.is_empty() {
        iq.filter.exclude_kinds.push(ItemKind::Collection);
    }
    filters::read(&mut iq, q);
    iq.start = start_index(q)?;
    iq.limit = q.u32("limit")?.unwrap_or(ItemQuery::MAX_LIMIT);
    let mut groups: Vec<Vec<Id>> = MUSIC_PARENTS
        .iter()
        .map(|k| q.known_ids(k))
        .filter(|g| !g.is_empty())
        .collect();
    if !groups.is_empty() {
        iq.recursive = true;
        match (&groups[..], iq.parent) {
            ([one], None) if one.len() == 1 => iq.parent = Some(one[0]),
            _ => iq.filter.below = std::mem::take(&mut groups),
        }
    }
    Ok(iq)
}

pub async fn items(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    items_inner(st, a).await
}

pub async fn items_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    items_inner(st, a).await
}

async fn items_inner(st: AppState, a: Authed) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let q = &a.query;
    let parent = q.id("parentid")?;
    // Jellyfin's `GetItems`: without a parent the list is about the root folder, and unless it is
    // recursive or asks for ids it is the views, not every title. A search and named kinds of
    // titles are answered as asked; the views have kinds of their own.
    let wants = q.list("includeitemtypes");
    let at_root = parent == Some(dto::root_id()) || parent.is_none();
    let view = |w: &String| {
        w.eq_ignore_ascii_case("collectionfolder") || w.eq_ignore_ascii_case("userview")
    };
    if at_root
        && (q.bool("recursive") != Some(true) || !wants.is_empty())
        && wants.iter().all(view)
        && q.list("ids").is_empty()
        && q.get("searchterm").is_none_or(str::is_empty)
        && !MUSIC_PARENTS.iter().any(|k| !q.list(k).is_empty())
    {
        let (start, limit) = (start_index(q)?, q.u32("limit")?);
        return crate::views::page(&st, a.session, true, start, limit).await;
    }
    if crate::playlists::among_others(q) {
        let counted = q.bool("enabletotalrecordcount") != Some(false);
        let part = (start_index(q)?, q.u32("limit")?, counted);
        let lists = crate::playlists::listed(&st, &a).await?;
        let Json(mut page) = items_inner_with(st, a, |_| {}).await?;
        crate::playlists::join(&mut page, lists, part);
        return Ok(Json(page));
    }
    items_inner_with(st, a, |_| {}).await
}

/// `/Items` with a last say on the query (the music routes force their item kinds).
pub(crate) async fn items_inner_with(
    st: AppState,
    a: Authed,
    tweak: impl FnOnce(&mut ItemQuery),
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let mut query = build_query(&a.query)?;
    tweak(&mut query);
    filters::note_unread(&a.query, &a.session.device.app);
    // Swiftly Player asks for `DateCreated` and shows it as the newest: a series counts with its
    // newest episode there. Any other app gets the date it names.
    let player = engine_core::tcswitch::is_swiftly_client(&a.session.device.app);
    for (field, _) in &mut query.sort {
        if player && *field == SortField::DateCreated {
            *field = SortField::DateLastContentAdded;
        }
        if matches!(field, SortField::Shuffle(_)) {
            let list = filters::list_name(&a.query);
            *field = SortField::Shuffle(st.core.shuffle_seed(&a.session, &list, query.start == 0));
        }
    }
    // Tracks of one album or artist come in album order unless the client sorts or searches.
    let by_place = query.sort.is_empty() && query.search.is_none();
    if by_place && query.kinds == [ItemKind::Track] && query.parent.is_some() {
        query.sort = vec![(SortField::TrackNumber, SortOrder::Ascending)];
    }
    if by_place && query.kinds == [ItemKind::Track] && !query.filter.below.is_empty() {
        query.sort = vec![
            (SortField::Album, SortOrder::Ascending),
            (SortField::TrackNumber, SortOrder::Ascending),
        ];
    }
    let wants = a.query.list("includeitemtypes");
    // Playlists are not items of a library: they answer under the playlists view, under their own
    // id (their entries) and for `IncludeItemTypes=Playlist` (the caller's own lists).
    if let Some(parent) = query.parent
        && (parent == dto::playlists_view_id()
            || crate::playlists::is_playlist(&st, &a, parent).await)
    {
        return if parent == dto::playlists_view_id() {
            crate::playlists::playlists_page(&st, a).await
        } else {
            crate::playlists::playlist_items_page(&st, a, parent).await
        };
    }
    if dto::item_kinds(&wants).is_empty()
        && wants.iter().any(|w| w.eq_ignore_ascii_case("playlist"))
    {
        return crate::playlists::playlists_page(&st, a).await;
    }
    // A box set is no folder on disk: its children are its members (Jellyfin: the linked children,
    // sorted by premiere date unless the client sorts).
    if let Some(parent) = query.parent {
        let s = a.session.clone();
        let members = blocking(&st.core, move |c| c.collection_member_ids(&s, parent)).await?;
        if let Some(members) = members {
            query.parent = None;
            // `Ids` picks among the members, here: a filter by ids takes no more than 500.
            let picked: std::collections::HashSet<Id> =
                std::mem::take(&mut query.ids).into_iter().collect();
            let mut members = members;
            members.retain(|m| picked.is_empty() || picked.contains(m));
            query.filter.among = Some(members);
            if by_place {
                query.sort = vec![(SortField::PremiereDate, SortOrder::Ascending)];
            }
        }
    }
    // `ArtistIds` of somebody who is only named on songs (`/Artists` lists them): the songs that
    // name them, or the albums those are on.
    if let Some(guest) = query.parent
        && ["artistids", "contributingartistids"]
            .iter()
            .any(|k| a.query.known_ids(k).contains(&guest))
    {
        let s = a.session.clone();
        let albums = query.kinds == [ItemKind::Album];
        let found = blocking(&st.core, move |c| {
            if !matches!(c.item(&s, guest), Err(EngineError::NotFound)) {
                return Ok(None);
            }
            let songs = match crate::music::performing_tracks(c, &s, guest) {
                Ok(v) => v,
                Err(EngineError::NotFound) => return Ok(None),
                Err(e) => return Err(e),
            };
            let mut seen = std::collections::HashSet::new();
            let mut ids: Vec<Id> = Vec::new();
            for v in &songs {
                let album = || v.music.as_ref()?.album.as_ref().map(|al| al.0);
                let id = if albums { album() } else { Some(v.row.id) };
                if let Some(id) = id.filter(|i| seen.insert(*i)) {
                    ids.push(id);
                }
            }
            Ok(Some(ids))
        })
        .await?;
        if let Some(ids) = found {
            query.parent = None;
            query.filter.among = Some(ids);
        }
    }
    if let Some(id) = a.query.id("adjacentto")? {
        let s = a.session.clone();
        let near = blocking(&st.core, move |c| c.adjacent_ids(&s, id)).await?;
        if query.ids.is_empty() {
            query.ids = near;
        } else {
            query.ids.retain(|i| near.contains(i));
        }
        if query.ids.is_empty() {
            filters::nothing(&mut query);
        }
    }
    query.filter.fold_collections = filters::folds(&query, &a.query);
    let genre_ids = a.query.known_ids("genreids");
    if !genre_ids.is_empty() {
        let s = a.session.clone();
        let names = blocking(&st.core, move |c| {
            crate::music::genres_of(c, &s, &genre_ids)
        })
        .await?;
        if names.is_empty() && query.genres.is_empty() {
            filters::nothing(&mut query);
        }
        query.genres.extend(names);
    }
    let studio_ids = a.query.known_ids("studioids");
    if !studio_ids.is_empty() {
        let names = crate::browse::studio_names(&st, &a, studio_ids).await?;
        if names.is_empty() {
            return Ok(Json(QueryResult {
                items: Vec::new(),
                total_record_count: 0,
                start_index: Some(0),
            }));
        }
        query.studios.extend(names);
    }
    let fields = Fields::parse(
        &a.query.list("fields"),
        &a.session.user.policy,
        a.session.is_admin(),
    );
    let with_sources = fields.media_sources
        || fields.media_streams
        || fields.chapters
        || fields.path
        || fields.trickplay;
    let unpaged = a.query.u32("limit")?.is_none();
    let count = a.query.bool("enabletotalrecordcount") != Some(false);
    query.no_pictures = a.query.bool("enableimages") == Some(false);
    query.no_user_data = a.query.bool("enableuserdata") == Some(false);
    let state = !query.no_user_data;
    let s = a.session;
    // The rows, their chapters and trickplay answers all come from disk: one blocking task.
    let (items, total, start) = blocking(&st.core, move |c| {
        let mut page = if let Some(text) = query.search.take() {
            // As in the browser: the closest title first (unless the app sorts), umlauts written
            // out, small mistakes.
            query.skip_total = !count;
            if unpaged {
                query.limit = u32::MAX;
            }
            c.search_items(&s, query, &text, true, with_sources)?
        } else if unpaged {
            c.items_unpaged(&s, query, with_sources)?
        } else if query.limit > ItemQuery::MAX_LIMIT {
            c.items_long(&s, query, with_sources)?
        } else {
            c.items_ex(&s, query, with_sources)?
        };
        if fields.remote_trailers && !with_sources {
            c.load_trailers(&mut page.items)?;
        }
        let items: Vec<BaseItemDto> = page
            .items
            .iter()
            .filter_map(|v| {
                let mut d = list_dto_core(c, v, &fields)?;
                if !state {
                    d.user_data = None;
                }
                if fields.chapters {
                    add_chapters(c, v, &mut d);
                }
                Some(d)
            })
            .collect();
        // An app that wants no total gets the length of the page, as in Jellyfin.
        let total = match page.total.filter(|_| count) {
            Some(t) => t as i64,
            None => items.len() as i64,
        };
        Ok((items, total, i64::from(page.start)))
    })
    .await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: Some(start),
    }))
}

/// `GET /Genres`: Jellyfin's genre list (ParentId, IncludeItemTypes, SearchTerm, SortBy=SortName,
/// SortOrder, StartIndex, Limit), each genre a `Genre` item.
pub async fn genres(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let mut query = build_query(&a.query)?;
    let desc = a
        .query
        .list("sortorder")
        .first()
        .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
    let term = query.search.take().map(|t| t.to_lowercase());
    // The term filters genre names here, not item titles; paging happens after it.
    let (start, limit) = (query.start, query.limit);
    query.start = 0;
    query.limit = ItemQuery::MAX_LIMIT;
    let s = a.session;
    let page = blocking(&st.core, move |c| c.genres(&s, query)).await?;
    let mut names: Vec<String> = page
        .items
        .into_iter()
        .filter(|n| term.as_ref().is_none_or(|t| n.to_lowercase().contains(t)))
        .collect();
    if desc {
        names.reverse();
    }
    let total = names.len() as i64;
    let server = st.core.server_id();
    let items: Vec<BaseItemDto> = names
        .iter()
        .skip(start as usize)
        .take(limit as usize)
        .filter_map(|n| dto::genre_dto(server, n))
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: Some(i64::from(start)),
    }))
}

pub async fn item(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(a.query.id("userid")?).await?;
    item_inner(st, id, a).await
}

pub async fn item_of(
    State(st): State<AppState>,
    Path((PId(uid), PId(id))): Path<(PId, PId)>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(Some(uid)).await?;
    item_inner(st, id, a).await
}

async fn item_inner(st: AppState, id: Id, a: Authed) -> ApiResult<Json<BaseItemDto>> {
    let policy = a.session.user.policy.clone();
    let admin = a.session.is_admin();
    let s = a.session.clone();
    let grant = a;
    // The root, a library and the made-up views are valid item ids for clients (the "view" detail).
    let s2 = s.clone();
    if let Some(d) = blocking(&st.core, move |c| crate::views::view_item(c, &s2, id)).await? {
        return Ok(Json(d));
    }
    let server = st.core.server_id();
    let s2 = s.clone();
    if let Ok(p) = blocking(&st.core, move |c| c.playlist(&s2, id)).await
        && let Some(d) = dto::playlist_dto(server, &p)
    {
        return Ok(Json(d));
    }
    let v = match blocking(&st.core, {
        let s = s.clone();
        move |c| c.item(&s, id)
    })
    .await
    {
        // The id of someone who only performs on songs: apps open the artist page by id. One who
        // is also an album artist is that album artist.
        Err(ApiError(EngineError::NotFound)) => {
            let found = blocking(&st.core, move |c| {
                let name = crate::music::performing_name(c, &s, id)?;
                Ok(c.real_artist_named(&s, &name)?.ok_or(name))
            })
            .await?;
            match found {
                Ok(v) => v,
                Err(name) => {
                    let d = dto::performing_artist_dto(server, &name);
                    return Ok(Json(d.ok_or(EngineError::NotFound)?));
                }
            }
        }
        r => r?,
    };
    // The id of a part file: the film as that part.
    let v = v.as_part(id).filter(|_| v.row.id != id).unwrap_or(v);
    if !v.sources.is_empty() {
        grant.grant_stream(id, None);
    }
    let fields = Fields::detail(&policy, admin);
    let d = blocking(&st.core, move |c| {
        detail_dto(c, server, &v, &fields).ok_or(EngineError::NotFound)
    })
    .await?;
    Ok(Json(d))
}

fn detail_dto(
    core: &engine_core::Core,
    server: Id,
    v: &engine_core::ItemView,
    fields: &Fields,
) -> Option<BaseItemDto> {
    let mut d = dto::item_dto(server, v, fields, true)?;
    d.trickplay = trickplay_of(core, v, false);
    add_chapters(core, v, &mut d);
    Some(d)
}

/// `GET /Items/{id}/AdditionalParts` (`/Videos/{id}/AdditionalParts`): the files of a film that
/// play after this one, each an item of its own (its id is the file's). Empty for a film in one
/// file; 404 for an item the user may not see.
pub async fn additional_parts(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let fields = Fields::detail(&a.session.user.policy, a.session.is_admin());
    let server = st.core.server_id();
    let s = a.session;
    let items = blocking(&st.core, move |c| {
        let v = c.item(&s, id)?;
        let here = v.parts.iter().position(|p| p.file_id == id).unwrap_or(0);
        Ok(v.parts
            .iter()
            .skip(here + 1)
            .filter_map(|p| detail_dto(c, server, &v.as_part(p.file_id)?, &fields))
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(QueryResult {
        total_record_count: items.len() as i64,
        start_index: Some(0),
        items,
    }))
}

/// `Trickplay` of an item's sources, keyed like `MediaSources[].Id` (the first source answers to
/// the item id, see `first_source_is_item`). `listed` reads through the core's short memory so a
/// list costs no disk read per row; the detail call reads the files themselves.
pub(crate) fn trickplay_of(
    core: &engine_core::Core,
    v: &engine_core::ItemView,
    listed: bool,
) -> Option<
    std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, swiftly_proto::item::TrickplayInfoDto>,
    >,
> {
    let files: Vec<Id> = v.sources.iter().map(|x| x.file.id).collect();
    if files.is_empty() {
        return None;
    }
    let found = if listed {
        core.trickplay_infos_listed(&files)
    } else {
        core.trickplay_infos(&files)
    };
    let id = v.row.id;
    crate::trickplay::dto_map(
        found
            .into_iter()
            .map(|(f, i)| (if Some(&f) == files.first() { id } else { f }, i))
            .collect(),
    )
}

/// The item DTO of a list row, with the extras a list may be asked for.
pub(crate) fn list_dto(
    st: &AppState,
    v: &engine_core::ItemView,
    fields: &Fields,
) -> Option<BaseItemDto> {
    list_dto_core(&st.core, v, fields)
}

/// [`list_dto`] for code already inside a `blocking` task.
pub(crate) fn list_dto_core(
    core: &engine_core::Core,
    v: &engine_core::ItemView,
    fields: &Fields,
) -> Option<BaseItemDto> {
    let mut d = dto::item_dto(core.server_id(), v, fields, false)?;
    if fields.trickplay {
        d.trickplay = trickplay_of(core, v, true);
    }
    Some(d)
}

/// `Chapters` from the first file of the item (empty list when it has none); an audiobook's
/// marks run over all its parts.
fn add_chapters(core: &engine_core::Core, v: &engine_core::ItemView, d: &mut BaseItemDto) {
    if let Some(list) = crate::books::chapters(v) {
        d.chapters = Some(list);
        return;
    }
    let Some(src) = v.sources.first() else { return };
    if let Ok(ch) = core.chapters(src.file.id) {
        let mut list = dto::chapters_dto(&ch);
        if let Ok(tags) = core.chapter_image_tags(v.row.id) {
            for (idx, tag, made) in tags {
                if let Some(c) = list.get_mut(idx as usize) {
                    c.image_tag = Some(tag);
                    c.image_date_modified =
                        swiftly_proto::time::format_unix_ms(made.saturating_mul(1000));
                }
            }
        }
        d.chapters = Some(list);
    }
}

/// The lists built from `Fields=`: loads the sources when `Path` was asked for (admin only).
pub(crate) fn list_fields(a: &Authed) -> Fields {
    Fields::parse(
        &a.query.list("fields"),
        &a.session.user.policy,
        a.session.is_admin(),
    )
}

pub(crate) async fn with_path_sources(
    st: &AppState,
    s: &engine_core::Session,
    fields: &Fields,
    mut views: Vec<engine_core::ItemView>,
) -> ApiResult<Vec<engine_core::ItemView>> {
    // The sources are asked for by `Fields=Path`, `MediaSources` or `MediaStreams`.
    let sources = fields.path || fields.media_sources || fields.media_streams || fields.trickplay;
    let trailers = fields.remote_trailers;
    if !(sources || trailers) {
        return Ok(views);
    }
    let s = s.clone();
    blocking(&st.core, move |c| {
        if sources {
            c.load_sources(&s, &mut views)?;
        }
        if trailers {
            c.load_trailers(&mut views)?;
        }
        Ok(views)
    })
    .await
}

fn wrap(
    st: &AppState,
    views: &[engine_core::ItemView],
    fields: &Fields,
) -> QueryResult<BaseItemDto> {
    let items: Vec<BaseItemDto> = views
        .iter()
        .filter_map(|v| list_dto(st, v, fields))
        .collect();
    QueryResult {
        total_record_count: items.len() as i64,
        start_index: Some(0),
        items,
    }
}

pub async fn seasons(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let fields = list_fields(&a);
    let special = a.query.bool("isspecialseason");
    let missing = a.query.bool("ismissing") == Some(true);
    let adjacent = a.query.id("adjacentto")?;
    let (s, who) = (a.session.clone(), a.session);
    let mut v = blocking(&st.core, move |c| c.seasons(&s, id)).await?;
    // Seasons without files do not exist here, so asking for the missing ones finds nothing.
    v.retain(|x| {
        let is_special = x.row.numbers.and_then(|n| n.season).unwrap_or(0) == 0;
        !missing && special.is_none_or(|want| want == is_special)
    });
    if let Some(id) = adjacent {
        v = engine_core::neighbours(v, |x| x.row.id == id);
    }
    let v = with_path_sources(&st, &who, &fields, v).await?;
    Ok(Json(wrap(&st, &v, &fields)))
}

pub async fn episodes(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let missing = a.query.bool("ismissing") == Some(true);
    let query = engine_core::EpisodeQuery {
        season: a.query.id("seasonid")?,
        season_number: a.query.u32("season")?,
        start_item: a.query.id("startitemid")?,
        adjacent_to: a.query.id("adjacentto")?,
        random: a
            .query
            .get("sortby")
            .is_some_and(|v| v.eq_ignore_ascii_case("random")),
        start: a.query.u32("startindex")?.unwrap_or(0),
        limit: a.query.u32("limit")?,
    };
    let fields = list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let mut page = blocking(&st.core, move |c| c.episode_page(&s, id, &query)).await?;
    if missing {
        // Episodes without files do not exist here.
        page.items.clear();
        page.total = Some(0);
    }
    // Only the page's own sources are loaded: a long series has thousands of files.
    let v = with_path_sources(&st, &who, &fields, page.items).await?;
    let mut out = wrap(&st, &v, &fields);
    out.total_record_count = page.total.map_or(out.total_record_count, |t| t as i64);
    out.start_index = Some(i64::from(page.start));
    Ok(Json(out))
}

pub async fn resume(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    resume_inner(st, a).await
}

pub async fn resume_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    resume_inner(st, a).await
}

async fn resume_inner(st: AppState, a: Authed) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let parent = a.query.id("parentid")?;
    let limit = a.query.u32("limit")?.unwrap_or(12);
    let fields = list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let v = blocking(&st.core, move |c| c.resume(&s, parent, limit)).await?;
    let mut v = with_path_sources(&st, &who, &fields, v).await?;
    // A film in parts goes on in the file the person stopped in.
    for view in &mut v {
        if let Some(part) = view.resume_part() {
            *view = part;
        }
    }
    Ok(Json(wrap(&st, &v, &fields)))
}

// ---- playback ----

/// `GET /Playback/BitrateTest?size=`: `size` bytes of noise (default 102400, 1 to 100000000, else
/// 400), like Jellyfin's `MediaInfoController`. The time it took also becomes the person's
/// measured speed for the optimized-version policy.
pub async fn bitrate_test(State(st): State<AppState>, a: Authed) -> ApiResult<Response> {
    let size = match a.query.u32("size") {
        Ok(Some(n)) if (1..=100_000_000).contains(&n) => u64::from(n),
        Ok(None) => 102_400,
        _ => {
            return Err(ApiError(EngineError::invalid(
                "size",
                "between 1 and 100000000",
            )));
        }
    };
    let mut res = Response::new(crate::stream::bitrate_test_body(
        st.core.clone(),
        a.session.user.id,
        size,
    ));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    Ok(res)
}

pub async fn playback_info(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
    body: Bytes,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    const KNOWN: [&str; 15] = [
        "UserId",
        "MaxStreamingBitrate",
        "StartTimeTicks",
        "AudioStreamIndex",
        "SubtitleStreamIndex",
        "MaxAudioChannels",
        "MediaSourceId",
        "LiveStreamId",
        "DeviceProfile",
        "EnableDirectPlay",
        "EnableDirectStream",
        "EnableTranscoding",
        "AllowVideoStreamCopy",
        "AllowAudioStreamCopy",
        "AutoOpenLiveStream",
    ];
    let req: PlaybackInfoDto = ci_json(&body, &KNOWN)?;
    a.check_user(req.user_id.or(a.query.id("userid")?)).await?;
    let wanted = req.media_source_id.or(a.query.id("mediasourceid")?);
    // A live TV channel (or a programme on one) opens a live stream instead (LIVE-1).
    let open = a.query.get("livestreamid").map(str::to_owned);
    let profile = req.device_profile.as_ref();
    if let Some(r) = crate::livetv::playback_info(&st, &a, id, open, profile).await? {
        return Ok(r.into_response());
    }
    // The path may carry a media source id (JellyCon) instead of the item id, and an app that was
    // signed in at the old server names the item (and its first source) by the id it had there.
    let (id, wanted) = blocking(&st.core, move |c| {
        let (item, path_source) = c.media_path_id(id, None)?;
        Ok(match wanted {
            Some(w) if c.is_item(w, item)? => (item, Some(item)),
            w => (item, w.or(path_source)),
        })
    })
    .await?;
    let mut profile = req.device_profile.as_ref().map(|v| {
        let mut p = ClientProfile::new(v);
        p.max_bitrate = req.max_streaming_bitrate.or(p.max_bitrate);
        p.allow_direct_play = req.enable_direct_play;
        p.allow_direct_stream = req.enable_direct_stream;
        p.allow_transcoding = req.enable_transcoding;
        p.audio_index = req.audio_stream_index;
        p.max_audio_channels = req.max_audio_channels;
        p
    });
    // Jellyfin `GetMaxBitrate`: a client outside the LAN is held to the remote limit.
    let asked_bps = profile
        .as_ref()
        .and_then(|p| p.max_bitrate)
        .or(req.max_streaming_bitrate)
        .and_then(|b| u64::try_from(b).ok());
    let capped_bps = st
        .core
        .capped_bitrate(&a.session, a.local, asked_bps)
        .and_then(|b| i64::try_from(b).ok());
    if let Some(p) = profile.as_mut() {
        p.max_bitrate = capped_bps.or(p.max_bitrate);
    }
    let token = a
        .client
        .token
        .as_ref()
        .map(|t| t.expose().to_owned())
        .filter(|t| {
            t.len() <= 128
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    let admin = a.session.is_admin();
    let s = a.session.clone();
    let may_transcode = s.user.policy.enable_transcoding;
    let max_bps = profile.as_ref().and_then(|p| p.max_bitrate).or(capped_bps);
    // A low MaxStreamingBitrate: the pre-made version of a file is offered as a direct stream
    // instead of a live transcode (OPT-2).
    let by_name = wanted.is_some();
    let (plan, decisions, ladders, natural_first, conversion_on) = blocking(&st.core, move |c| {
        let mut plan = c.playback_info(&s, id)?;
        // The file that `/Videos/{id}/stream` plays when the client names no source.
        let natural_first = plan.sources.first().map(|v| v.file.id);
        // WP-U4: under a low limit the file of the item that fits comes first (the apps take the
        // first source when they have no earlier choice). Not when the client named a source.
        if !by_name {
            c.order_for_limit(
                &mut plan.sources,
                max_bps.and_then(|b| u64::try_from(b).ok()),
            );
        }
        let d = c.decide_play(&s, &plan.sources, profile.as_ref(), max_bps);
        let ladders: Vec<Option<String>> = plan
            .sources
            .iter()
            .map(|src| {
                c.optimized_direct_url(
                    &s,
                    plan.item.row.id,
                    src.file.id,
                    max_bps,
                    engine_core::conditions::rate_of(src)
                        .and_then(|r| i64::try_from(r.bps()?).ok()),
                )
            })
            .collect();
        Ok((plan, d, ladders, natural_first, c.transcoding_enabled()))
    })
    .await?;
    // Only an item this user may see earns a grant, so random ids can not crowd the map.
    let item_id = plan.item.row.id;
    a.grant_stream(id, wanted.filter(|w| *w != item_id));
    let mut media_sources = Vec::new();
    let mut error_code = None;
    for ((src, verdict), ladder) in plan.sources.iter().zip(decisions).zip(ladders) {
        let method = verdict.method_word();
        let Verdict { decision, why } = verdict;
        // The item's own id names its first source, like its file id does.
        let is_first = Some(src.file.id) == natural_first;
        if wanted.is_some_and(|w| src.file.id != w && !(is_first && w == item_id)) {
            continue;
        }
        let Some(mut dto) = dto::source_dto(src, admin) else {
            continue;
        };
        if is_first {
            dto.id = item_id;
        }
        // The tracks this very answer starts with: an explicit choice comes back as it was asked.
        let plays = decision
            .as_ref()
            .and_then(|d| u32::try_from(d.audio_index?).ok())
            .or_else(|| src.starting_audio(req.audio_stream_index));
        let index = |i: Option<u32>| i.and_then(|i| i32::try_from(i).ok());
        dto.default_audio_stream_index = index(plays);
        dto.default_subtitle_stream_index =
            index(src.starting_subtitle(req.subtitle_stream_index, plays));
        // A pre-made version carries only the file's own track.
        let ladder = ladder.filter(|_| {
            decision.is_none()
                || src.asked_audio(req.audio_stream_index).is_some()
                || plays == src.native_audio()
        });
        match decision {
            None => {
                dto.supports_direct_play = false;
                dto.supports_direct_stream = false;
                dto.supports_transcoding = false;
                error_code = Some(if may_transcode {
                    PlaybackErrorCode::NoCompatibleStream
                } else {
                    PlaybackErrorCode::NotAllowed
                });
            }
            Some(d) if d.method == PlayMethod::DirectPlay => {
                if let Some(p) = req.device_profile.as_ref() {
                    dto::apply_subtitle_profile(&mut dto.media_streams, p);
                }
                dto.supports_transcoding = st.core.transcoding_available() && may_transcode;
            }
            Some(d) => {
                // Bitmap subtitles cannot be sent beside a transcode: the one the client chose
                // is burned in (`Encode`), the others are left out (`Drop`).
                for m in dto.media_streams.iter_mut().filter(|m| {
                    m.kind == swiftly_proto::MediaStreamType::Subtitle
                        && m.delivery_method == Some(swiftly_proto::SubtitleDeliveryMethod::Embed)
                }) {
                    m.delivery_method = Some(if Some(m.index) == req.subtitle_stream_index {
                        swiftly_proto::SubtitleDeliveryMethod::Encode
                    } else {
                        swiftly_proto::SubtitleDeliveryMethod::Drop
                    });
                }
                dto.supports_direct_play = false;
                dto.supports_direct_stream = d.method == PlayMethod::DirectStream;
                dto.supports_transcoding = true;
                dto.transcoding_url = Some(transcoding_url(
                    item_id,
                    src.file.id,
                    &plan.play_session_id,
                    &d,
                    token.as_deref(),
                    dto.media_streams
                        .iter()
                        .find(|m| {
                            m.delivery_method == Some(swiftly_proto::SubtitleDeliveryMethod::Encode)
                        })
                        .map(|m| m.index),
                ));
                let (protocol, container) = match d.song {
                    Some(s) if !s.hls => ("http", s.container),
                    _ => ("hls", "mp4"),
                };
                dto.transcoding_sub_protocol = protocol.into();
                dto.transcoding_container = Some(container.into());
            }
        }
        // One line per question: the first source is the one an app takes.
        if media_sources.is_empty() {
            let premade = ladder.is_some();
            st.core.note_decision(
                &a.session,
                Decided {
                    api: "jellyfin",
                    play_session: &plan.play_session_id,
                    item: item_id,
                    source: src,
                    method: if premade {
                        tcswitch::method::PREMADE
                    } else {
                        method
                    },
                    limit_asked: asked_bps.filter(|b| *b > 0),
                    limit: max_bps
                        .and_then(|b| u64::try_from(b).ok())
                        .filter(|b| *b > 0),
                    reasons: why,
                    conversion_on,
                },
            );
        }
        // Also when no live stream fits the low limit (no decision): the pre-made version does.
        if let Some(url) = ladder {
            error_code = None;
            dto.supports_direct_play = false;
            dto.supports_direct_stream = true;
            dto.supports_transcoding = true;
            dto.transcoding_url = Some(url.clone());
            dto.transcoding_sub_protocol = "hls".into();
            dto.transcoding_container = Some("mp4".into());
            dto.direct_stream_url = Some(url);
        }
        if let Some(t) = token.as_deref() {
            dto::key_in_subtitle_addresses(&mut dto.media_streams, t);
        }
        media_sources.push(dto);
    }
    Ok(Json(PlaybackInfoResponse {
        media_sources,
        play_session_id: Some(plan.play_session_id),
        error_code,
    })
    .into_response())
}

/// `/videos/{item}/master.m3u8?...` (a song: `/audio/{item}/master.m3u8` or `stream.{ext}`), relative
/// like Jellyfin's, with `api_key` when the request came with a token. Only ids, numbers and fixed words go in.
fn transcoding_url(
    item: Id,
    source: Id,
    play_session: &str,
    d: &PlayDecision,
    token: Option<&str>,
    burn_subtitle: Option<i32>,
) -> String {
    let mut q = vec![
        format!("MediaSourceId={source}"),
        format!("PlaySessionId={play_session}"),
    ];
    if d.song.is_none() {
        let video = if d.video == Vid::Copy { "copy" } else { "h264" };
        q.push(format!("VideoCodec={video}"));
    }
    let audio = match d.song {
        Some(s) => s.codec,
        None if d.audio == Aud::Copy => "copy",
        None => "aac",
    };
    q.push(format!("AudioCodec={audio}"));
    if let Some(i) = d.audio_index {
        q.push(format!("AudioStreamIndex={i}"));
    }
    if let Some(b) = d.max_bitrate {
        q.push(format!("VideoBitrate={b}"));
    }
    if let Some(s) = d.sound {
        q.push(format!("AudioBitrate={}", s.bitrate));
        q.push(format!("MaxAudioChannels={}", s.channels));
        if let Some(hz) = s.max_sample_rate {
            q.push(format!("AudioSampleRate={hz}"));
        }
    }
    if let Some(i) = burn_subtitle {
        q.push(format!("SubtitleStreamIndex={i}"));
    }
    q.push(format!("TranscodeReasons={}", d.reasons.join(",")));
    if let Some(t) = token {
        q.push(format!("api_key={t}"));
    }
    let path = match d.song {
        Some(s) if !s.hls => format!("/audio/{item}/stream.{}", s.container),
        Some(_) => format!("/audio/{item}/master.m3u8"),
        None => format!("/videos/{item}/master.m3u8"),
    };
    format!("{path}?{}", q.join("&"))
}

const START_KEYS: [&str; 14] = [
    "LiveStreamId",
    "ItemId",
    "MediaSourceId",
    "PositionTicks",
    "PlaySessionId",
    "CanSeek",
    "IsPaused",
    "IsMuted",
    "AudioStreamIndex",
    "SubtitleStreamIndex",
    "VolumeLevel",
    "PlayMethod",
    "EventName",
    "Failed",
];

async fn report(
    st: AppState,
    a: Authed,
    kind: ProgressKind,
    (item, media_source): (Id, Option<Id>),
    ticks: Option<Ticks>,
    extra: engine_core::PlayExtra,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| {
        let (item, position_ms) = c.whole_film(
            item,
            media_source,
            ticks.map(Ticks::as_ms),
            kind == ProgressKind::Start,
        )?;
        let r = ProgressReport {
            kind,
            item,
            position_ms,
        };
        // A live TV channel has no play state (LIVE-1).
        if c.livetv_channel(&s, r.item).ok().flatten().is_some() {
            return Ok(());
        }
        c.report_progress_ex(&s, r, extra)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn playing_start(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let i: PlaybackStartInfo = ci_json(&body, &START_KEYS)?;
    let extra = crate::accounts::with_queue(crate::accounts::extra_of(&i), &body);
    report(
        st,
        a,
        ProgressKind::Start,
        (i.item_id, i.media_source_id),
        i.position_ticks,
        extra,
    )
    .await
}

pub async fn playing_progress(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let i: PlaybackProgressInfo = ci_json(&body, &START_KEYS)?;
    let extra = crate::accounts::with_queue(crate::accounts::extra_of(&i.start), &body);
    report(
        st,
        a,
        ProgressKind::Progress,
        (i.start.item_id, i.start.media_source_id),
        i.start.position_ticks,
        extra,
    )
    .await
}

pub async fn playing_stopped(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let i: PlaybackStopInfo = ci_json(&body, &START_KEYS)?;
    // A live stream ends with its playback (a client that never calls /LiveStreams/Close).
    if let Some(stream) = i.live_stream_id.clone() {
        let s = a.session.clone();
        blocking(&st.core, move |c| {
            c.live_stream_close(&s, &stream);
            Ok(())
        })
        .await?;
    }
    report(
        st,
        a,
        ProgressKind::Stop,
        (i.item_id, i.media_source_id),
        i.position_ticks,
        engine_core::PlayExtra {
            play_session_id: i.play_session_id,
            media_source: i.media_source_id,
            failed: i.failed,
            ..engine_core::PlayExtra::default()
        },
    )
    .await
}

// ---- empty lists ----

/// `/Items/{id}/Similar` (also `/Movies/{id}/Similar`, `/Shows/{id}/Similar`): the core's
/// similar titles for the user, `Limit` (default 12) of them.
pub async fn similar(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let limit = a.query.u32("limit")?.unwrap_or(12);
    let fields = Fields::parse(
        &a.query.list("fields"),
        &a.session.user.policy,
        a.session.is_admin(),
    );
    let s = a.session;
    let views = blocking(&st.core, move |c| c.similar(&s, id, limit)).await?;
    let server = st.core.server_id();
    let items: Vec<BaseItemDto> = views
        .iter()
        .filter_map(|v| dto::item_dto(server, v, &fields, false))
        .collect();
    Ok(Json(QueryResult {
        total_record_count: items.len() as i64,
        items,
        start_index: Some(0),
    }))
}

/// Which extras a route lists.
#[derive(Clone, Copy)]
pub enum ExtraList {
    /// `/LocalTrailers`.
    Trailers,
    /// `/SpecialFeatures`: every extra that is not a trailer.
    Features,
}

async fn extras_of(
    st: &AppState,
    a: Authed,
    id: Id,
    which: ExtraList,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    let fields = Fields::parse(
        &a.query.list("fields"),
        &a.session.user.policy,
        a.session.is_admin(),
    );
    let server = st.core.server_id();
    let s = a.session;
    let views = blocking(&st.core, move |c| c.extras(&s, id)).await?;
    let out = views
        .iter()
        .filter(|v| {
            let trailer = engine_domain::extra_type_of(&v.row.logical_key)
                == Some(engine_domain::ExtraType::Trailer);
            trailer == matches!(which, ExtraList::Trailers)
        })
        .filter_map(|v| dto::item_dto(server, v, &fields, false))
        .collect();
    Ok(Json(out))
}

pub async fn local_trailers(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    extras_of(&st, a, id, ExtraList::Trailers).await
}

pub async fn special_features(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    extras_of(&st, a, id, ExtraList::Features).await
}

pub async fn local_trailers_of(
    State(st): State<AppState>,
    Path((PId(uid), PId(id))): Path<(PId, PId)>,
    mut a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    extras_of(&st, a, id, ExtraList::Trailers).await
}

pub async fn special_features_of(
    State(st): State<AppState>,
    Path((PId(uid), PId(id))): Path<(PId, PId)>,
    mut a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    extras_of(&st, a, id, ExtraList::Features).await
}

// ---- images (a token when the server demands one, SEC-S1; ids are not guessable) ----

type ImgQuery = axum::extract::Query<std::collections::HashMap<String, String>>;

pub async fn image(
    State(st): State<AppState>,
    auth: crate::extract::ImageAuth,
    Path((PId(id), Word(kind))): Path<(PId, Word)>,
    axum::extract::Query(q): ImgQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    serve_image(st.core, auth.0, id, kind, 0, q, headers).await
}

pub async fn image_indexed(
    State(st): State<AppState>,
    auth: crate::extract::ImageAuth,
    Path((PId(id), Word(kind), index)): Path<(PId, Word, u32)>,
    axum::extract::Query(q): ImgQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    serve_image(st.core, auth.0, id, kind, index, q, headers).await
}

/// The Jellyfin image query, keys compared without case; unknown keys are ignored.
fn img_param(q: &std::collections::HashMap<String, String>, key: &str) -> Option<String> {
    q.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.clone())
}

fn status_only(code: StatusCode) -> Response {
    let mut r = Response::new(axum::body::Body::empty());
    *r.status_mut() = code;
    r
}

/// Size and quality values are digits only (no sign, no fraction, at most 9 digits); anything else
/// is a 400. Big values are fine: the image service clamps them (SEC-35).
fn validate_img_query(q: &std::collections::HashMap<String, String>) -> Result<(), ApiError> {
    for k in [
        "maxwidth",
        "maxheight",
        "width",
        "height",
        "fillwidth",
        "fillheight",
        "quality",
    ] {
        if let Some(v) = img_param(q, k) {
            let v = v.trim();
            if v.is_empty() || v.len() > 9 || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad_request("image size and quality must be whole numbers"));
            }
        }
    }
    Ok(())
}

fn img_num(q: &std::collections::HashMap<String, String>, key: &str) -> Option<u32> {
    img_param(q, key).and_then(|v| v.trim().parse().ok())
}

/// The one image path of both APIs: visibility check for a signed-in caller (decision S1), then
/// the resize or original with ETag/304 and immutable caching when the URL carries a `tag`.
pub async fn serve_image(
    core: engine_core::Core,
    session: Option<engine_core::Session>,
    id: Id,
    kind: String,
    index: u32,
    q: std::collections::HashMap<String, String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    validate_img_query(&q)?;
    if let Some(s) = session {
        blocking(&core, move |c| c.check_image_visible(&s, id)).await?;
    } else {
        // Pictures go out without a token (apps load them so), but nobody can say then who asks,
        // and some people may see no channels: a logo needs the tag that only the channel list
        // names.
        let tag = img_param(&q, "tag");
        let secret = tokio::task::spawn_blocking({
            let c = core.clone();
            move || crate::livetv::logo_without_tag(&c, id, tag.as_deref())
        });
        if secret.await.unwrap_or(true) {
            return Err(EngineError::NotFound.into());
        }
    }
    let etag_in = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let resize = [
        "maxwidth",
        "maxheight",
        "width",
        "height",
        "fillwidth",
        "fillheight",
    ]
    .iter()
    .any(|k| img_num(&q, k).is_some());
    // `tag` in the URL means the client got the URL from the item: the content under it never changes.
    let immutable = img_param(&q, "tag").is_some_and(|t| !t.is_empty());
    let cache_control = if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=86400"
    };
    if resize && let Some(svc) = core.image_service().cloned() {
        let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
        // A `format` in the URL counts more than what the client says it accepts.
        let asked = img_param(&q, "format").and_then(|v| engine_images::OutFormat::from_param(&v));
        let format = asked.unwrap_or_else(|| engine_images::OutFormat::negotiate(accept));
        let mut req = engine_images::Request::new(std::path::PathBuf::new(), format);
        req.strict = asked.is_some();
        req.max_width = img_num(&q, "maxwidth").or(img_num(&q, "width"));
        req.max_height = img_num(&q, "maxheight").or(img_num(&q, "height"));
        req.fill_width = img_num(&q, "fillwidth");
        req.fill_height = img_num(&q, "fillheight");
        req.quality = img_num(&q, "quality").map_or(80, engine_images::clamp_quality);
        // The finished copy first: the original may lie on a disk that sleeps.
        let (k2, r2, s2) = (kind.clone(), req.clone(), svc.clone());
        let done = blocking(&core, move |c| {
            let Ok(row) = c.image(id, dto::image_aliases(&k2), index) else {
                return Ok(None);
            };
            let (path, tag) = (row.path.into(), row.tag);
            Ok(s2.recall(&engine_images::Request { path, tag, ..r2 }))
        })
        .await?;
        let done = match done {
            Some(done) => Ok(done),
            None => {
                let img = image_source(&core, id, kind.clone(), index).await?;
                (req.path, req.tag) = (img.path, img.tag);
                svc.render(req).await
            }
        };
        match done {
            Ok(done) => {
                let etag = format!("\"{}\"", done.etag);
                if etag_in.as_deref() == Some(etag.as_str()) {
                    let mut r = Response::new(axum::body::Body::empty());
                    *r.status_mut() = StatusCode::NOT_MODIFIED;
                    if let Ok(v) = HeaderValue::from_str(&etag) {
                        r.headers_mut().insert(header::ETAG, v);
                    }
                    return Ok(r);
                }
                let file = tokio::fs::File::open(&done.path)
                    .await
                    .map_err(|_| EngineError::NotFound)?;
                let mut r = Response::new(axum::body::Body::from_stream(
                    tokio_util::io::ReaderStream::new(file),
                ));
                let h = r.headers_mut();
                h.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(done.content_type),
                );
                h.insert(header::CONTENT_LENGTH, HeaderValue::from(done.size));
                h.insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static(cache_control),
                );
                h.insert(header::VARY, HeaderValue::from_static("Accept"));
                if let Ok(v) = HeaderValue::from_str(&etag) {
                    h.insert(header::ETAG, v);
                }
                return Ok(r);
            }
            Err(engine_images::ImageError::Busy) => {
                let mut r = Response::new(axum::body::Body::empty());
                *r.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                r.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
                return Ok(r);
            }
            Err(
                engine_images::ImageError::TooLarge
                | engine_images::ImageError::Unsupported
                | engine_images::ImageError::FileTooBig,
            ) => return Ok(status_only(StatusCode::UNPROCESSABLE_ENTITY)),
            // A decoder hiccup: the original may still be served, but only after the same checks.
            Err(e) => tracing::warn!(error = %e, "image resize failed, trying the original"),
        }
    }
    serve_original(core, id, kind, index, etag_in, cache_control).await
}

/// The file behind an image URL: the cached logo of a live channel, else the item's stored picture.
async fn image_source(
    core: &engine_core::Core,
    id: Id,
    kind: String,
    index: u32,
) -> ApiResult<engine_core::ImageFile> {
    if let Some(logo) = crate::livetv::channel_logo(core, id, &kind, index).await {
        return logo;
    }
    blocking(core, move |c| {
        c.image_file(id, dto::image_aliases(&kind), index)
    })
    .await
}

async fn serve_original(
    core: engine_core::Core,
    id: Id,
    kind: String,
    index: u32,
    etag_in: Option<String>,
    cache_control: &'static str,
) -> ApiResult<Response> {
    // The core opens the stored image path after the same root check as streams; it is streamed.
    let img = image_source(&core, id, kind, index).await?;
    let checked = img.path.clone();
    let ok = tokio::task::spawn_blocking(move || engine_images::check_original(&checked))
        .await
        .map_err(|_| EngineError::NotFound)?;
    if ok.is_err() {
        return Ok(status_only(StatusCode::UNPROCESSABLE_ENTITY));
    }
    if etag_in.as_deref() == Some(format!("\"{}\"", img.tag).as_str()) {
        let mut r = Response::new(axum::body::Body::empty());
        *r.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(r);
    }
    let file = tokio::fs::File::from_std(img.file);
    let mut r = Response::new(axum::body::Body::from_stream(
        tokio_util::io::ReaderStream::new(file),
    ));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(img.content_type),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(img.size));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("\"{}\"", img.tag)) {
        h.insert(header::ETAG, v);
    }
    Ok(r)
}

// ---- identify (administrators only): /Items/RemoteSearch/{Movie,Series}, /Items/RemoteSearch/Apply/{id}

fn ci_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// A PIN session is never an administrator session (SEC-15), as in `Core::require_admin`.
pub(crate) fn admin_only(a: &Authed) -> Result<(), ApiError> {
    if a.session.user.policy.is_administrator && !a.session.device.pin_login {
        Ok(())
    } else {
        Err(EngineError::Forbidden.into())
    }
}

async fn remote_search(
    st: AppState,
    a: Authed,
    body: Bytes,
    kind: &'static str,
) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let v: Value = serde_json::from_slice(&body).map_err(|_| bad_request("body is not JSON"))?;
    let info = ci_get(&v, "searchinfo").unwrap_or(&v);
    let name = ci_get(info, "name")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(200).collect::<String>())
        .ok_or_else(|| bad_request("Name is required"))?;
    let year = ci_get(info, "year")
        .and_then(Value::as_i64)
        .and_then(|y| i32::try_from(y).ok());
    let hits = blocking(&st.core, move |c| c.remote_search(kind, &name, year)).await?;
    let out: Vec<Value> = hits
        .into_iter()
        .map(|h| {
            json!({
                "Name": h.title,
                "ProductionYear": h.year,
                "Overview": h.overview,
                "SearchProviderName": "TheMovieDb",
                "ProviderIds": { "Tmdb": h.external_id },
            })
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

pub async fn remote_search_movie(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    remote_search(st, a, body, "movie").await
}

pub async fn remote_search_series(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    remote_search(st, a, body, "series").await
}

const MB_PROVIDER: &str = "MusicBrainz";

/// The search name of a music query: `SearchInfo.Name`, the first album artist as a narrowing.
fn music_query(body: &Bytes) -> Result<(String, Option<String>), ApiError> {
    let v: Value = serde_json::from_slice(body).map_err(|_| bad_request("body is not JSON"))?;
    let info = ci_get(&v, "searchinfo").unwrap_or(&v);
    let cut = |s: &str| s.chars().take(200).collect::<String>();
    let name = ci_get(info, "name")
        .and_then(Value::as_str)
        .map(cut)
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| bad_request("Name is required"))?;
    let artist = ci_get(info, "albumartists")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .map(cut)
        .filter(|n| !n.trim().is_empty());
    Ok((name, artist))
}

/// `POST /Items/RemoteSearch/MusicAlbum`: release groups of MusicBrainz, the shape of Jellyfin's
/// `RemoteSearchResult` (album artist and artists as nested results).
pub async fn remote_search_music_album(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let (name, artist) = music_query(&body)?;
    let s = a.session;
    let hits = blocking(&st.core, move |c| {
        c.music_search_albums(&s, &name, artist.as_deref())
    })
    .await?;
    let out: Vec<Value> = hits
        .into_iter()
        .map(|h| {
            let who = h.artist.as_ref().map(|n| {
                let mut ids = serde_json::Map::new();
                if let Some(id) = &h.artist_mbid {
                    ids.insert("MusicBrainzArtist".into(), json!(id));
                }
                json!({ "Name": n, "ProviderIds": ids })
            });
            json!({
                "Name": h.title,
                "ProductionYear": h.year,
                "SearchProviderName": MB_PROVIDER,
                "ProviderIds": { "MusicBrainzReleaseGroup": h.mbid },
                "AlbumArtist": who,
                "Artists": who.map(|w| vec![w]).unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

/// `POST /Items/RemoteSearch/MusicArtist`.
pub async fn remote_search_music_artist(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let (name, _) = music_query(&body)?;
    let s = a.session;
    let hits = blocking(&st.core, move |c| c.music_search_artists(&s, &name)).await?;
    let out: Vec<Value> = hits
        .into_iter()
        .map(|h| {
            json!({
                "Name": h.name,
                "Overview": h.disambiguation,
                "SearchProviderName": MB_PROVIDER,
                "ProviderIds": { "MusicBrainzArtist": h.mbid },
            })
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

/// `POST /Items/RemoteSearch/Apply/{id}`: the provider ids of the chosen result re-match the
/// item (TMDB for films and series, MusicBrainz for albums and artists).
pub async fn remote_search_apply(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    let v: Value = serde_json::from_slice(&body).map_err(|_| bad_request("body is not JSON"))?;
    let ids = ci_get(&v, "providerids");
    let id_of = |k: &str| {
        ids.and_then(|p| ci_get(p, k))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let (group, release, artist) = (
        id_of("musicbrainzreleasegroup"),
        id_of("musicbrainzalbum"),
        id_of("musicbrainzartist"),
    );
    let s = a.session;
    if group.is_some() || release.is_some() || artist.is_some() {
        blocking(&st.core, move |c| {
            c.music_identify_apply(
                &s,
                id,
                group.as_deref(),
                release.as_deref(),
                artist.as_deref(),
            )
        })
        .await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let tmdb = id_of("tmdb")
        .filter(|s| s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| bad_request("ProviderIds.Tmdb is required"))?;
    blocking(&st.core, move |c| {
        c.identify_apply(&s, id, engine_domain::Provider::Tmdb, &tmdb)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- unknown routes ----

/// Every unknown route is logged with the client name (compatibility gaps) and answers 404.
/// Paths that were already logged, with the time of the last WARN: one WARN per path per hour.
static SEEN_UNKNOWN: std::sync::Mutex<Vec<(String, std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());
const UNKNOWN_WARN_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
const UNKNOWN_KEEP: usize = 256;

/// True when this path should be logged as a WARN now (not seen within the last hour).
fn warn_unknown_now(path: &str) -> bool {
    let now = std::time::Instant::now();
    let Ok(mut seen) = SEEN_UNKNOWN.lock() else {
        return true;
    };
    seen.retain(|(_, t)| now.duration_since(*t) < UNKNOWN_WARN_EVERY);
    if seen.iter().any(|(p, _)| p == path) {
        return false;
    }
    if seen.len() >= UNKNOWN_KEEP {
        seen.remove(0);
    }
    seen.push((path.to_owned(), now));
    true
}

pub async fn unknown(Client(c): Client, req: Request) -> StatusCode {
    let orig = req
        .extensions()
        .get::<OriginalPath>()
        .map(|p| crate::redact::redact_path(&p.0))
        .unwrap_or_default();
    let ua = user_agent_of(&req);
    let shown: String = orig.chars().take(200).collect();
    // Plugin routes of other servers (`/JellyTwiggy/...`, Streamyfin's `/Streamyfin/config`) are
    // expected misses: a Jellyfin without that plugin answers 404 too; logged at debug only.
    let lower = orig.to_ascii_lowercase();
    let quiet = lower.starts_with("/jellytwiggy/") || lower.starts_with("/streamyfin/");
    if quiet {
        tracing::debug!(method = %req.method(), path = %orig, "plugin route not served");
    } else if warn_unknown_now(&format!("{} {}", req.method(), shown.to_ascii_lowercase())) {
        tracing::warn!(method = %req.method(), path = %shown, client = %c.client, user_agent = %ua, "unknown route (logged once per method and path per hour)");
    } else {
        tracing::debug!(method = %req.method(), path = %shown, client = %c.client, user_agent = %ua, "unknown route");
    }
    StatusCode::NOT_FOUND
}

/// `GET /Users/{id}/Images/{kind}`: anonymous (clients load avatars before login). Only `Primary`
/// exists; 404 when the user has no avatar. A request with `tag` may be cached for good because the
/// tag changes with the file.
pub async fn user_image(
    State(st): State<AppState>,
    Path((PId(id), Word(kind))): Path<(PId, Word)>,
    axum::extract::Query(q): ImgQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if !kind.eq_ignore_ascii_case("primary") {
        return Ok(status_only(StatusCode::NOT_FOUND));
    }
    let av = blocking(&st.core, move |c| Ok(c.avatar(c.resolve_user(id)))).await?;
    let Some(av) = av else {
        return Ok(status_only(StatusCode::NOT_FOUND));
    };
    let etag = format!("\"{}\"", av.tag());
    let mut out = if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|t| t.trim().trim_start_matches("W/") == etag)
        }) {
        status_only(StatusCode::NOT_MODIFIED)
    } else {
        let path = av.path.clone();
        let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
            .await
            .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
            .map_err(|_| ApiError(EngineError::NotFound))?;
        let mut r = Response::new(axum::body::Body::from(bytes));
        r.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(av.mime));
        r
    };
    let h = out.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    let cache = if img_param(&q, "tag").is_some_and(|t| t == av.tag()) {
        "public, max-age=31536000, immutable"
    } else {
        "public, no-cache"
    };
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(out)
}

/// `POST /Users/{id}/Images/Primary`: the user themself or an administrator. The body is the image,
/// base64 encoded the way Jellyfin clients send it, or the raw file.
pub async fn user_image_post(
    State(st): State<AppState>,
    Path((PId(id), Word(kind))): Path<(PId, Word)>,
    AuthedBig(a, place): AuthedBig,
    body: Bytes,
) -> ApiResult<StatusCode> {
    set_user_image(st, id, &kind, a, body, place).await
}

pub async fn user_image_delete(
    State(st): State<AppState>,
    Path((PId(id), Word(kind))): Path<(PId, Word)>,
    a: Authed,
) -> ApiResult<StatusCode> {
    del_user_image(st, id, &kind, a).await
}

/// `GET /UserImage?userId=` (Jellyfin 10.10+; Swiftfin, Android TV): the avatar of the token's user or a named one.
pub async fn user_image_get_q(
    State(st): State<AppState>,
    a: Authed,
    axum::extract::Query(q): ImgQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let id = a.query.id("userid")?.unwrap_or(a.session.user.id);
    user_image(
        State(st),
        Path((PId(id), Word("primary".into()))),
        axum::extract::Query(q),
        headers,
    )
    .await
}

/// `GET /Items/{id}/Images`: the pictures an item has (Kodi lists them before it fetches).
pub async fn image_infos(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Vec<Value>>> {
    let s = a.session;
    blocking(&st.core, move |c| c.check_image_visible(&s, id)).await?;
    let mut out = Vec::new();
    for kind in ["Primary", "Backdrop", "Logo", "Thumb", "Banner"] {
        if let Ok(img) = image_source(&st.core, id, kind.to_owned(), 0).await {
            let meta = tokio::fs::metadata(&img.path).await.ok();
            let size = meta.as_ref().map_or(0, |m| m.len());
            let tag = meta
                .and_then(|m| m.modified().ok())
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            out.push(json!({"ImageType": kind, "ImageIndex": 0, "ImageTag": format!("{tag:x}{size:x}"), "Size": size}));
        }
    }
    Ok(Json(out))
}

/// `POST /UserImage?userId=` (Jellyfin 10.10+): the same for the token's user or a named one.
pub async fn user_image_post_q(
    State(st): State<AppState>,
    AuthedBig(a, place): AuthedBig,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let id = a.query.id("userid")?.unwrap_or(a.session.user.id);
    set_user_image(st, id, "primary", a, body, place).await
}

pub async fn user_image_delete_q(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    let id = a.query.id("userid")?.unwrap_or(a.session.user.id);
    del_user_image(st, id, "primary", a).await
}

async fn set_user_image(
    st: AppState,
    id: Id,
    kind: &str,
    a: Authed,
    body: Bytes,
    place: crate::big::Place,
) -> ApiResult<StatusCode> {
    if !kind.eq_ignore_ascii_case("primary") {
        return Err(bad_request("users only have a Primary image"));
    }
    let s = a.session;
    blocking(&st.core, move |c| {
        let _place = place;
        let bytes = engine_auth::avatar::upload_bytes(&body)?;
        c.set_avatar(&s, c.resolve_user(id), &bytes)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn del_user_image(st: AppState, id: Id, kind: &str, a: Authed) -> ApiResult<StatusCode> {
    if !kind.eq_ignore_ascii_case("primary") {
        return Err(bad_request("users only have a Primary image"));
    }
    let s = a.session;
    blocking(&st.core, move |c| c.delete_avatar(&s, c.resolve_user(id))).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The defaults of Jellyfin's `DisplayPreferencesDto`.
fn display_defaults(id: &str, client: &str) -> Value {
    serde_json::json!({
        "Id": id,
        "SortBy": "SortName",
        "RememberIndexing": false,
        "PrimaryImageHeight": 250,
        "PrimaryImageWidth": 250,
        "CustomPrefs": {},
        "ScrollDirection": "Horizontal",
        "ShowBackdrop": true,
        "RememberSorting": false,
        "SortOrder": "Ascending",
        "ShowSidebar": false,
        "Client": client,
    })
}

/// A display-preferences id or client name: short printable ASCII, never a path.
fn display_word(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_graphic())
}

async fn display_args(a: &Authed, id: &str) -> Result<(engine_domain::Id, String), ApiError> {
    let client = a.query.get("client").unwrap_or("").to_owned();
    if !display_word(id) || !display_word(&client) {
        return Err(ApiError(engine_domain::EngineError::invalid(
            "client",
            "missing or bad",
        )));
    }
    let user = a.query.id("userid")?.unwrap_or(a.session.user.id);
    a.allow_user(user).await?;
    Ok((user, client))
}

/// `GET /DisplayPreferences/{id}?userId&client`: stored per user and client, else the defaults.
pub async fn display_get(
    State(st): State<AppState>,
    Path(id): Path<String>, // lint-security: allow SEC-26 validated by display_word
    a: Authed,
) -> ApiResult<Json<Value>> {
    let (user, client) = display_args(&a, &id).await?;
    let s = a.session;
    let (c2, id2) = (client.clone(), id.clone());
    let stored = blocking(&st.core, move |c| c.display_prefs(&s, user, &c2, &id2)).await?;
    let mut out = display_defaults(&id, &client);
    if let (Some(Value::Object(src)), Some(dst)) = (stored, out.as_object_mut()) {
        for (k, v) in src {
            dst.insert(k, v);
        }
    }
    Ok(Json(out))
}

/// `POST /DisplayPreferences/{id}?userId&client`: 204.
pub async fn display_post(
    State(st): State<AppState>,
    Path(id): Path<String>, // lint-security: allow SEC-26 validated by display_word
    a: Authed,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    let (user, client) = display_args(&a, &id).await?;
    let v: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError(engine_domain::EngineError::invalid("body", "not JSON")))?;
    let s = a.session;
    blocking(&st.core, move |c| {
        c.set_display_prefs(&s, user, &client, &id, v)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn user_agent_of(req: &Request) -> String {
    req.headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}
