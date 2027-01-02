//! Browse, search and admin routes Jellyfin clients call besides `/Items`: counts, filters, years,
//! studios, people, search hints, library refresh, scheduled tasks, logs, storage, plugins and
//! the Live TV "not set up" answers. Shapes follow Jellyfin's controllers (logic only).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use engine_domain::search_text::TitleSearch;
use engine_domain::{Distinct, EngineError, Id, ItemKind, ItemQuery};
use serde_json::{Value, json};
use swiftly_proto::item::{BaseItemDto, QueryResult};

use crate::ci::{PId, PName};
use crate::dto;
use crate::error::ApiError;
use crate::extract::Authed;
use crate::handlers::admin_only;
use crate::{AppState, blocking};

type ApiResult<T> = Result<T, ApiError>;

fn page_of(items: Vec<BaseItemDto>, total: u64, start: u32) -> Json<QueryResult<BaseItemDto>> {
    Json(QueryResult {
        items,
        total_record_count: total as i64,
        start_index: Some(i64::from(start)),
    })
}

fn paging(a: &Authed) -> ApiResult<(u32, u32)> {
    let start = a.query.u32("startindex")?.unwrap_or(0).min(10_000_000);
    let limit = a
        .query
        .u32("limit")?
        .unwrap_or(ItemQuery::MAX_LIMIT)
        .min(ItemQuery::MAX_LIMIT);
    Ok((start, limit))
}

/// The query the filter, studio and year routes share: parent, kinds, recursive.
fn scope(a: &Authed) -> ApiResult<ItemQuery> {
    Ok(ItemQuery {
        parent: a.query.id("parentid")?,
        kinds: dto::item_kinds(&a.query.list("includeitemtypes")),
        recursive: true,
        ..ItemQuery::default()
    })
}

// ---- Items/Counts ----

pub async fn items_counts(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let s = a.session;
    let v = blocking(&st.core, move |c| {
        let n = |k| c.count_kind(&s, k);
        let (movie, series, episode, artist, song, album, boxset) = (
            n(ItemKind::Movie)?,
            n(ItemKind::Series)?,
            n(ItemKind::Episode)?,
            n(ItemKind::Artist)?,
            n(ItemKind::Track)?,
            n(ItemKind::Album)?,
            n(ItemKind::Collection)?,
        );
        Ok(json!({
            "MovieCount": movie,
            "SeriesCount": series,
            "EpisodeCount": episode,
            "ArtistCount": artist,
            "ProgramCount": 0,
            "TrailerCount": 0,
            "SongCount": song,
            "AlbumCount": album,
            "MusicVideoCount": 0,
            "BoxSetCount": boxset,
            "BookCount": 0,
            "ItemCount": movie + series + episode + song + album + boxset,
        }))
    })
    .await?;
    Ok(Json(v))
}

/// `GET /JellyTwiggy/LibraryResolutions`: a plugin's route that Swiftly Player asks for the numbers of its server page.
pub async fn library_resolutions(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let s = a.session;
    let [films, episodes] = blocking(&st.core, move |c| c.size_counts(&s)).await?;
    let one = |n: engine_domain::SizeCounts| json!({"4K": n.uhd, "1080p": n.p1080, "720p": n.p720, "SD": n.sd});
    Ok(Json(json!({"Movie": one(films), "Episode": one(episodes)})))
}

// ---- Items/Filters, Items/Filters2 ----

/// The years of everything the query selects, oldest first. No kinds given means every kind, like
/// Jellyfin: an episode of 2019 counts although its series began in 2011.
fn years_in(
    c: &engine_core::Core,
    s: &engine_core::Session,
    q: ItemQuery,
) -> engine_domain::Result<Vec<i32>> {
    let mut out: Vec<i32> = c
        .distinct(s, q, Distinct::Year)?
        .iter()
        .filter_map(|y| y.parse().ok())
        .filter(|y| *y > 0)
        .collect();
    out.sort_unstable();
    Ok(out)
}

/// The tags of everything the query selects, A to Z, each once whatever its case.
fn tags(
    c: &engine_core::Core,
    s: &engine_core::Session,
    q: &ItemQuery,
) -> engine_domain::Result<Vec<String>> {
    let mut out = std::collections::BTreeMap::new();
    for t in c.distinct(s, q.clone(), Distinct::Tag)? {
        out.entry(t.to_lowercase()).or_insert(t);
    }
    Ok(out.into_values().collect())
}

pub async fn items_filters(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let q = scope(&a)?;
    let s = a.session;
    let (f, tags, years) = blocking(&st.core, move |c| {
        Ok((
            c.facets(&s, q.clone())?,
            tags(c, &s, &q)?,
            years_in(c, &s, q)?,
        ))
    })
    .await?;
    Ok(Json(json!({
        "Genres": f.genres,
        "Tags": tags,
        "OfficialRatings": f.official_ratings,
        "Years": years,
    })))
}

pub async fn items_filters2(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let q = scope(&a)?;
    let s = a.session;
    let (f, tags) = blocking(&st.core, move |c| {
        Ok((c.facets(&s, q.clone())?, tags(c, &s, &q)?))
    })
    .await?;
    let genres: Vec<Value> = f
        .genres
        .iter()
        .filter_map(|g| dto::genre_dto(st.core.server_id(), g))
        .map(|d| json!({"Name": d.name, "Id": d.id}))
        .collect();
    Ok(Json(json!({"Genres": genres, "Tags": tags})))
}

// ---- Years ----

pub async fn years(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let (start, limit) = paging(&a)?;
    let desc = a
        .query
        .list("sortorder")
        .first()
        .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
    let q = scope(&a)?;
    let s = a.session;
    let mut ys = blocking(&st.core, move |c| years_in(c, &s, q)).await?;
    if desc {
        ys.reverse();
    }
    let total = ys.len() as u64;
    let server = st.core.server_id();
    let items = ys
        .into_iter()
        .skip(start as usize)
        .take(limit as usize)
        .filter_map(|y| dto::year_dto(server, y))
        .collect();
    Ok(page_of(items, total, start))
}

pub async fn year(
    State(st): State<AppState>,
    Path(PName(y)): Path<PName>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(a.query.id("userid")?).await?;
    let year: i32 = y.parse().map_err(|_| EngineError::NotFound)?;
    let s = a.session;
    let ys = blocking(&st.core, move |c| years_in(c, &s, ItemQuery::default())).await?;
    if !ys.contains(&year) {
        return Err(EngineError::NotFound.into());
    }
    dto::year_dto(st.core.server_id(), year)
        .map(Json)
        .ok_or_else(|| EngineError::NotFound.into())
}

// ---- Studios ----

pub async fn studios(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let (start, limit) = paging(&a)?;
    let term = a.query.get("searchterm").unwrap_or("").to_lowercase();
    let desc = a
        .query
        .list("sortorder")
        .first()
        .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
    let q = scope(&a)?;
    let s = a.session;
    let f = blocking(&st.core, move |c| c.facets(&s, q)).await?;
    let mut names: Vec<String> = f
        .studios
        .into_iter()
        .filter(|n| term.is_empty() || n.to_lowercase().contains(&term))
        .collect();
    if desc {
        names.reverse();
    }
    let total = names.len() as u64;
    let server = st.core.server_id();
    let items = names
        .iter()
        .skip(start as usize)
        .take(limit as usize)
        .filter_map(|n| dto::studio_dto(server, n))
        .collect();
    Ok(page_of(items, total, start))
}

pub async fn studio(
    State(st): State<AppState>,
    Path(PName(name)): Path<PName>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(a.query.id("userid")?).await?;
    let s = a.session;
    let f = blocking(&st.core, move |c| c.facets(&s, ItemQuery::default())).await?;
    let found = f
        .studios
        .iter()
        .find(|n| n.eq_ignore_ascii_case(&name))
        .ok_or(EngineError::NotFound)?;
    dto::studio_dto(st.core.server_id(), found)
        .map(Json)
        .ok_or_else(|| EngineError::NotFound.into())
}

/// Studio names for `StudioIds` (ids made by [`dto::studio_id`]).
pub async fn studio_names(st: &AppState, a: &Authed, ids: Vec<Id>) -> ApiResult<Vec<String>> {
    let s = a.session.clone();
    let f = blocking(&st.core, move |c| c.facets(&s, ItemQuery::default())).await?;
    Ok(f.studios
        .into_iter()
        .filter(|n| ids.contains(&dto::studio_id(n)))
        .collect())
}

// ---- Persons ----

pub async fn persons(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let (start, limit) = paging(&a)?;
    let term = a.query.get("searchterm").unwrap_or("").to_owned();
    let s = a.session;
    let page = blocking(&st.core, move |c| c.persons(&s, &term, start, limit)).await?;
    let server = st.core.server_id();
    let items = page
        .items
        .iter()
        .filter_map(|p| dto::person_dto(server, p))
        .collect();
    Ok(page_of(items, page.total.unwrap_or(0), start))
}

pub async fn person(
    State(st): State<AppState>,
    Path(PName(name)): Path<PName>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(a.query.id("userid")?).await?;
    let s = a.session;
    let p = blocking(&st.core, move |c| c.person_by_name(&s, &name)).await?;
    dto::person_dto(st.core.server_id(), &p)
        .map(Json)
        .ok_or_else(|| EngineError::NotFound.into())
}

// ---- Search/Hints ----

pub async fn search_hints(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let (start, limit) = paging(&a)?;
    let term: String = a
        .query
        .get("searchterm")
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    if term.is_empty() {
        return Ok(Json(json!({"SearchHints": [], "TotalRecordCount": 0})));
    }
    let mut kinds = dto::item_kinds(&a.query.list("includeitemtypes"));
    let want_people = a.query.list("includeitemtypes").is_empty()
        || a.query
            .list("includeitemtypes")
            .iter()
            .any(|t| t.eq_ignore_ascii_case("person"));
    if kinds.is_empty() {
        kinds = vec![
            ItemKind::Movie,
            ItemKind::Series,
            ItemKind::Episode,
            ItemKind::Collection,
            ItemKind::Book,
            ItemKind::AudioBook,
        ];
    }
    let s = a.session;
    let term2 = term.clone();
    let (items, people) = blocking(&st.core, move |c| {
        let list = ItemQuery {
            kinds,
            recursive: true,
            start,
            limit,
            hide_missing: true,
            ..ItemQuery::default()
        };
        let search = TitleSearch::new(&term2);
        let mut page = c.search_items(&s, list.clone(), &term2, false, false)?;
        let mut people = if want_people {
            c.find_persons(&s, &search, false, 10)?
        } else {
            Vec::new()
        };
        // A guess never stands beside a hit, be it a title or a person.
        if page.total == Some(0) && people.is_empty() && search.may_be_misspelled() {
            page = c.search_items(&s, list, &term2, true, false)?;
            if want_people {
                people = c.find_persons(&s, &search, true, 10)?;
            }
        }
        if start > 0 {
            people.clear();
        }
        Ok((page, people))
    })
    .await?;
    let server = st.core.server_id();
    let mut hints: Vec<Value> = Vec::new();
    for v in &items.items {
        let Some(d) = dto::item_dto(server, v, &dto::Fields::default(), false) else {
            continue;
        };
        let Ok(Value::Object(m)) = serde_json::to_value(&d) else {
            continue;
        };
        let get = |k: &str| m.get(k).cloned().unwrap_or(Value::Null);
        let mut h = serde_json::Map::new();
        h.insert("ItemId".into(), get("Id"));
        h.insert("Id".into(), get("Id"));
        h.insert("Name".into(), get("Name"));
        h.insert("MatchedTerm".into(), json!(term));
        h.insert("Type".into(), get("Type"));
        h.insert(
            "IsFolder".into(),
            json!(m.get("IsFolder").and_then(Value::as_bool).unwrap_or(false)),
        );
        for (from, to) in [
            ("ProductionYear", "ProductionYear"),
            ("RunTimeTicks", "RunTimeTicks"),
            ("IndexNumber", "IndexNumber"),
            ("ParentIndexNumber", "ParentIndexNumber"),
            ("MediaType", "MediaType"),
            ("SeriesName", "Series"),
        ] {
            if let Some(x) = m.get(from).filter(|x| !x.is_null()) {
                h.insert(to.into(), x.clone());
            }
        }
        if let Some(t) = m.get("ImageTags").and_then(|t| t.get("Primary")) {
            h.insert("PrimaryImageTag".into(), t.clone());
        }
        hints.push(Value::Object(h));
    }
    for p in &people {
        hints.push(json!({
            "ItemId": p.id, "Id": p.id, "Name": p.name, "MatchedTerm": term,
            "Type": "Person", "IsFolder": false,
        }));
    }
    let total = items.total.unwrap_or(0) + people.len() as u64;
    Ok(Json(
        json!({"SearchHints": hints, "TotalRecordCount": total}),
    ))
}

// ---- Users list ----

/// `GET /Users`: administrators get everyone (optionally without hidden or disabled accounts);
/// anybody else gets only their own account (names of others stay private).
pub async fn users(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let hidden = a.query.bool("ishidden");
    let disabled = a.query.bool("isdisabled");
    let is_admin = a.session.is_admin();
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let list = if is_admin {
            c.admin_users(&s)?
        } else {
            vec![s.user.clone()]
        };
        Ok(list
            .iter()
            .filter(|u| hidden.is_none_or(|h| u.policy.is_hidden == h))
            .filter(|u| disabled.is_none_or(|d| u.policy.is_disabled == d))
            .filter_map(|u| serde_json::to_value(dto::user_dto_seen_by(c, u, is_admin)).ok())
            .collect::<Vec<Value>>())
    })
    .await?;
    Ok(Json(Value::Array(out)))
}

// ---- Library ----

fn folder_list(st: &AppState, libs: &[engine_domain::Library]) -> Json<QueryResult<BaseItemDto>> {
    let server = st.core.server_id();
    let items: Vec<BaseItemDto> = libs
        .iter()
        .filter_map(|l| dto::view_dto(server, l))
        .collect();
    page_of(items.clone(), items.len() as u64, 0)
}

pub async fn media_folders(
    State(st): State<AppState>,
    a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let s = a.session;
    let libs = blocking(&st.core, move |c| c.views(&s)).await?;
    Ok(folder_list(&st, &libs))
}

pub async fn virtual_folders(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let s = a.session;
    let libs = blocking(&st.core, move |c| c.allowed_libraries(&s)).await?;
    let out: Vec<Value> = libs
        .iter()
        .map(|l| {
            let ct = dto::view_dto(st.core.server_id(), l).and_then(|d| d.collection_type);
            json!({
                "Name": l.name,
                "Locations": l.roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "CollectionType": ct,
                "LibraryOptions": crate::images::options_json(l),
                "ItemId": l.id,
                "PrimaryImageItemId": l.id,
                "RefreshProgress": null,
                "RefreshStatus": "Idle",
            })
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

/// `POST /Library/Refresh` (Radarr, Sonarr, autoscan): scan.
pub async fn library_refresh(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    st.hooks.scan_all();
    Ok(StatusCode::NO_CONTENT)
}

/// Longest list of paths one `Library/Media/Updated` call may carry.
const MAX_UPDATES: usize = 500;

/// The paths of a `Library/Media/Updated` body that are safe to scan: absolute, no `..`, and
/// inside a library root. Anything else is dropped; well-formed paths outside every root come
/// back second (to be reported). The path is only ever scanned, never served.
pub(crate) fn paths_in_roots(
    body: &[u8],
    roots: &[std::path::PathBuf],
) -> Result<(Vec<std::path::PathBuf>, Vec<std::path::PathBuf>), ApiError> {
    use std::path::Component;
    let v: Value = serde_json::from_slice(body)
        .map_err(|_| crate::error::bad_request("the body is not JSON"))?;
    let list = v
        .as_object()
        .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case("updates")))
        .and_then(|(_, v)| v.as_array())
        .ok_or_else(|| crate::error::bad_request("Updates is missing"))?;
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut outside: Vec<std::path::PathBuf> = Vec::new();
    for u in list.iter().take(MAX_UPDATES) {
        let Some(raw) = u
            .as_object()
            .and_then(|m| m.iter().find(|(k, _)| k.eq_ignore_ascii_case("path")))
            .and_then(|(_, v)| v.as_str())
        else {
            continue;
        };
        if raw.len() > 4096 || raw.contains('\0') {
            continue;
        }
        let p = std::path::PathBuf::from(raw);
        let clean = p.is_absolute()
            && p.components().all(|c| {
                matches!(
                    c,
                    Component::RootDir | Component::Prefix(_) | Component::Normal(_)
                )
            });
        if !clean {
            continue;
        }
        if roots.iter().any(|r| p.starts_with(r)) {
            if !out.contains(&p) {
                out.push(p);
            }
        } else if outside.len() < 8 && !outside.contains(&p) {
            outside.push(p);
        }
    }
    Ok((out, outside))
}

/// Scans the paths of an `Updates` body that lie in a library; reports those outside.
async fn scan_updates(st: &AppState, a: Authed, body: &[u8]) -> ApiResult<()> {
    let s = a.session;
    let roots: Vec<std::path::PathBuf> = blocking(&st.core, move |c| c.allowed_libraries(&s))
        .await?
        .into_iter()
        .flat_map(|l| l.roots)
        .collect();
    let (paths, outside) = paths_in_roots(body, &roots)?;
    for p in &outside {
        st.hooks.path_outside_libraries(p);
    }
    if !paths.is_empty() {
        st.hooks.path_inside_libraries();
        st.hooks.scan_paths(paths);
    }
    Ok(())
}

/// `POST /Library/Media/Updated` (Radarr, Sonarr: `{Updates:[{Path, UpdateType}]}`): a targeted
/// scan of just those paths, not of the whole library. Paths outside every library root are
/// ignored; the call still answers 204 like Jellyfin.
pub async fn media_updated(
    State(st): State<AppState>,
    a: Authed,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    scan_updates(&st, a, &body).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The value of a query key, whatever its case (Jellyfin reads `tmdbId` and `tmdbid` alike).
fn query_value(q: &std::collections::HashMap<String, String>, key: &str) -> Option<String> {
    q.iter()
        .find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty())
        .map(|(_, v)| v.trim().to_owned())
}

/// `POST /Library/Movies/Updated|Added?tmdbId=&imdbId=` (Jellyfin; Radarr on Emby/Jellyfin): a
/// scan of the folders of the movies with that id. A body with `Updates` is read as
/// `Library/Media/Updated`. Unknown ids do nothing; the call answers 204 like Jellyfin.
pub async fn movies_updated(
    State(st): State<AppState>,
    a: Authed,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    if let Some(id) = query_value(&q, "tmdbId") {
        st.hooks.scan_title(engine_domain::Provider::Tmdb, &id);
    }
    if let Some(id) = query_value(&q, "imdbId") {
        st.hooks.scan_title(engine_domain::Provider::Imdb, &id);
    }
    if !body.is_empty() {
        scan_updates(&st, a, &body).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /Library/Series/Updated|Added?tvdbId=` (Jellyfin; Sonarr on Emby/Jellyfin): like
/// [`movies_updated`] for the series with that TVDB id (`tmdbId` is accepted too).
pub async fn series_updated(
    State(st): State<AppState>,
    a: Authed,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    if let Some(id) = query_value(&q, "tvdbId") {
        st.hooks.scan_title(engine_domain::Provider::Tvdb, &id);
    }
    if let Some(id) = query_value(&q, "tmdbId") {
        st.hooks.scan_title(engine_domain::Provider::Tmdb, &id);
    }
    if !body.is_empty() {
        scan_updates(&st, a, &body).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Cuts text for the activity log: no control characters, at most `max` characters.
fn log_text(v: Option<&Value>, max: usize) -> String {
    v.and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect()
}

/// `POST /Notifications/Admin` (Radarr, Sonarr "Connect"): a line in the activity log.
pub async fn notify_admin(
    State(st): State<AppState>,
    a: Authed,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    let v: Value = serde_json::from_slice(&body)
        .map_err(|_| crate::error::bad_request("the body is not JSON"))?;
    let get = |k: &str| {
        v.as_object()
            .and_then(|m| m.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)))
            .map(|(_, v)| v)
    };
    let name = log_text(get("name"), 120);
    let desc = log_text(get("description"), 500);
    let text = match (name.is_empty(), desc.is_empty()) {
        (false, false) => format!("{name}: {desc}"),
        (false, true) => name,
        (true, _) => desc,
    };
    if text.is_empty() {
        return Err(crate::error::bad_request("Name or Description is missing"));
    }
    let severity = match log_text(get("notificationlevel"), 16)
        .to_ascii_lowercase()
        .as_str()
    {
        "error" => "error",
        "warning" => "warning",
        _ => "info",
    };
    tracing::info!(target: "activity", severity, %text, "notification from a connected app");
    let user = a.session.user.id;
    let severity = severity.to_owned();
    blocking(&st.core, move |c| {
        c.log_activity(engine_core::activity::Line {
            kind: "Notification",
            name: &text,
            overview: None,
            severity: &severity,
            user: Some(user),
            item: None,
        });
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /System/ActivityLog/Entries` (administrator): the activity log, newest first, in
/// Jellyfin's shape. Filters: `startIndex`, `limit` (default 100, at most 500), `minDate`
/// (ISO 8601) and `hasUserId`.
pub async fn activity_entries(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let start = a.query.u32("startindex")?.unwrap_or(0).min(10_000_000);
    let limit = a.query.u32("limit")?.unwrap_or(100);
    let min_at = match a.query.get("mindate").filter(|v| !v.is_empty()) {
        None => None,
        Some(v) => Some(
            crate::livetv::parse_iso(v)
                .ok_or_else(|| crate::error::bad_request("invalid minDate"))?,
        ),
    };
    let q = engine_domain::ActivityQuery {
        start,
        limit,
        min_at,
        has_user: a.query.bool("hasuserid"),
    };
    let s = a.session;
    let (rows, total) = blocking(&st.core, move |c| c.activity(&s, q)).await?;
    let zero = "0".repeat(32);
    let items: Vec<Value> = rows
        .iter()
        .map(|e| {
            let severity = match e.severity.as_str() {
                "error" => "Error",
                "warning" => "Warning",
                _ => "Information",
            };
            let mut v = json!({
                "Id": e.id,
                "Name": e.name,
                "Type": e.kind,
                "Date": swiftly_proto::time::format_unix_ms(e.at),
                "UserId": e.user_id.map_or_else(|| zero.clone(), |u| u.to_string()),
                "Severity": severity,
            });
            if let Some(o) = &e.overview {
                v["Overview"] = json!(o);
                v["ShortOverview"] = json!(o.chars().take(100).collect::<String>());
            }
            if let Some(i) = e.item_id {
                v["ItemId"] = json!(i.to_string());
            }
            v
        })
        .collect();
    Ok(Json(json!({
        "Items": items,
        "TotalRecordCount": total,
        "StartIndex": start,
    })))
}

/// `GET /System/Configuration`: the connection test of Radarr and Sonarr reads it, Kodi and the web
/// client read it as any signed-in person (Jellyfin asks for no more than that). The metadata
/// language and country of the server, else fixed values; nothing private.
pub async fn configuration(State(st): State<AppState>, _a: Authed) -> ApiResult<Json<Value>> {
    let (language, country) = blocking(&st.core, |c| Ok(c.metadata_locale())).await?;
    Ok(Json(json!({
        "PreferredMetadataLanguage": language,
        "MetadataCountryCode": country,
        "EnableMetrics": false,
        "IsStartupWizardCompleted": true,
        "EnableFolderView": false,
    })))
}

/// `GET /System/Configuration/{key}`: only `encoding` exists. The web client reads the fallback font
/// switch before it draws styled subtitles, Kodi whether the server encodes in hardware.
pub async fn named_configuration(
    Path(PName(key)): Path<PName>,
    _a: Authed,
) -> ApiResult<Json<Value>> {
    if !key.eq_ignore_ascii_case("encoding") {
        return Err(EngineError::NotFound.into());
    }
    Ok(Json(json!({
        "EnableFallbackFont": false,
        "EnableHardwareEncoding": false,
        "EnableSubtitleExtraction": true,
        "HardwareAccelerationType": "none",
    })))
}

/// `POST /Items/{id}/Refresh?ReplaceAllImages=`: a library id scans that library; a title is
/// read again (files and metadata; fields locked by hand stay, `ReplaceAllImages=true` also
/// chooses its pictures again).
pub async fn item_refresh(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    let replace = a
        .query
        .get("replaceallimages")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let s = a.session;
    let (lib, folders) = blocking(&st.core, move |c| {
        if let Ok(l) = c.library_for(&s, id) {
            return Ok((l.id, Vec::new()));
        }
        let lib = c.item(&s, id).map(|v| v.row.library_id)?;
        Ok((lib, c.refresh_item(&s, id, replace)?))
    })
    .await?;
    if folders.is_empty() {
        st.hooks.scan_library(lib);
    } else {
        st.hooks.scan_paths(folders);
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- Scheduled tasks ----

/// Jellyfin's own id of the "Scan Media Library" task, so clients that remember it still find it.
const SCAN_TASK: &str = crate::tasks::SCAN_TASK_ID;

/// The single scan task of a build without a job runner (tests).
fn scan_task() -> Value {
    json!({
        "Name": "Scan Media Library",
        "State": "Idle",
        "Id": SCAN_TASK,
        "Triggers": [],
        "Description": "Scans all libraries for new, changed and removed files.",
        "Category": "Library",
        "IsHidden": false,
        "Key": "RefreshLibrary",
    })
}

/// `GET /ScheduledTasks`: the real job list of the server.
pub async fn tasks(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let hidden = a.query.bool("ishidden") == Some(true);
    let enabled = a.query.bool("isenabled");
    let list = if hidden || enabled == Some(false) {
        Vec::new()
    } else if let Some(h) = st.hooks.task_host() {
        h.tasks().iter().map(crate::tasks::jellyfin_task).collect()
    } else {
        vec![scan_task()]
    };
    Ok(Json(Value::Array(list)))
}

pub async fn task(
    State(st): State<AppState>,
    Path(PName(id)): Path<PName>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    if let Some(h) = st.hooks.task_host() {
        return h
            .tasks()
            .iter()
            .find(|t| crate::tasks::task_id(&t.key).eq_ignore_ascii_case(&id))
            .map(|t| Json(crate::tasks::jellyfin_task(t)))
            .ok_or_else(|| EngineError::NotFound.into());
    }
    if id.eq_ignore_ascii_case(SCAN_TASK) {
        Ok(Json(scan_task()))
    } else {
        Err(EngineError::NotFound.into())
    }
}

/// The key of the task with this Jellyfin id.
fn task_key(host: &dyn crate::tasks::TaskHost, id: &str) -> Option<String> {
    host.tasks()
        .into_iter()
        .map(|t| t.key)
        .find(|k| crate::tasks::task_id(k).eq_ignore_ascii_case(id))
}

/// `POST /ScheduledTasks/Running/{id}`: starts the task; one that runs already is left alone.
pub async fn task_start(
    State(st): State<AppState>,
    Path(PName(id)): Path<PName>,
    a: Authed,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    if let Some(h) = st.hooks.task_host() {
        let key = task_key(h.as_ref(), &id).ok_or(EngineError::NotFound)?;
        return match h.run(&key) {
            crate::tasks::RunOutcome::Unknown => Err(EngineError::NotFound.into()),
            _ => Ok(StatusCode::NO_CONTENT),
        };
    }
    if !id.eq_ignore_ascii_case(SCAN_TASK) {
        return Err(EngineError::NotFound.into());
    }
    st.hooks.scan_all();
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /ScheduledTasks/Running/{id}`: stops a running task that can be stopped; others are
/// accepted as a no-op, like Jellyfin does for a task that is not running.
pub async fn task_stop(
    State(st): State<AppState>,
    Path(PName(id)): Path<PName>,
    a: Authed,
) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    if let Some(h) = st.hooks.task_host() {
        let key = task_key(h.as_ref(), &id).ok_or(EngineError::NotFound)?;
        return match h.cancel(&key) {
            crate::tasks::CancelOutcome::Unknown => Err(EngineError::NotFound.into()),
            _ => Ok(StatusCode::NO_CONTENT),
        };
    }
    if id.eq_ignore_ascii_case(SCAN_TASK) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(EngineError::NotFound.into())
    }
}

// ---- System ----

/// `GET /System/Logs`: the engine logs to its console (Docker logs), so there are no files.
pub async fn logs(a: Authed) -> ApiResult<Json<Vec<Value>>> {
    admin_only(&a)?;
    Ok(Json(Vec::new()))
}

/// `GET /System/Logs/Log?name=`: no file exists, so always 404.
pub async fn log_file(a: Authed) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    Err(EngineError::NotFound.into())
}

pub async fn storage(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    admin_only(&a)?;
    let hooks = std::sync::Arc::clone(&st.hooks);
    let folder = move |p: &std::path::Path| {
        json!({
            "Path": p.display().to_string(),
            "FreeSpace": hooks.free_bytes(p),
            "UsedSpace": null,
            "StorageType": null,
            "DeviceId": null,
        })
    };
    let base = st.hooks.config_dir().unwrap_or_default();
    let s = a.session;
    let libs = blocking(&st.core, move |c| c.allowed_libraries(&s)).await?;
    let libraries: Vec<Value> = libs
        .iter()
        .map(|l| {
            json!({
                "Id": l.id,
                "Name": l.name,
                "Folders": l.roots.iter().map(|r| folder(r)).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({
        "ProgramDataFolder": folder(&base),
        "WebFolder": folder(&base),
        "ImageCacheFolder": folder(&base.join("images")),
        "CacheFolder": folder(&base.join("cache")),
        "LogFolder": folder(&base),
        "InternalMetadataFolder": folder(&base.join("metadata")),
        "TranscodingTempFolder": folder(&base.join("transcodes")),
        "Libraries": libraries,
    })))
}

/// `POST /System/Restart`: the engine has no in-process restart (the container's restart policy
/// owns that), so this is accepted and logged, and nothing happens.
pub async fn restart(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    admin_only(&a)?;
    if !st.hooks.restart() {
        tracing::warn!(
            "System/Restart asked for: this server restarts through its container, nothing done"
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /System/Endpoint`: whether the caller sits on the server itself or in the home network. Apps
/// choose their streaming quality by it. `IsLocalNetwork` is the engine's old name of
/// `IsInNetwork`, kept for one more release.
pub async fn endpoint(a: Authed) -> Json<Value> {
    Json(json!({
        "IsLocal": a.loopback,
        "IsInNetwork": a.local,
        "IsLocalNetwork": a.local,
    }))
}

/// `GET /Plugins`: the engine has no Jellyfin plugins. The extension way is webhooks out and in,
/// API keys and scheduled calls (`docs/API.md` "Webhooks and events"); a sandboxed WASM host
/// comes after the alpha. The answer stays empty on purpose.
pub async fn plugins(_a: Authed) -> Json<Vec<Value>> {
    Json(Vec::new())
}

// ---- empty answers for features the engine does not have ----

/// A route whose answer is an empty JSON array (`/Movies/Recommendations`: no shelves yet).
pub async fn empty_array(_a: Authed) -> Json<Value> {
    Json(json!([]))
}

/// `GET /Items/{id}/Intros` (cinema intros): none.
pub async fn intros(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    blocking(&st.core, move |c| c.item(&s, id).map(|_| ())).await?;
    Ok(Json(
        json!({"Items": [], "TotalRecordCount": 0, "StartIndex": 0}),
    ))
}

pub async fn intros_of(
    State(st): State<AppState>,
    Path((PId(uid), PId(id))): Path<(PId, PId)>,
    mut a: Authed,
) -> ApiResult<Json<Value>> {
    a.check_user(Some(uid)).await?;
    let s = a.session;
    blocking(&st.core, move |c| c.item(&s, id).map(|_| ())).await?;
    Ok(Json(
        json!({"Items": [], "TotalRecordCount": 0, "StartIndex": 0}),
    ))
}
