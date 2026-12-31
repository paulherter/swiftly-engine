//! The Swiftly API's request routes while a Seerr is connected: create and list go to Seerr as
//! the user's mapped account and come back in the Swiftly request form. The age rule of the
//! library applies to what a user may request (see `guard`).

use engine_core::Session;
use engine_domain::{EngineError, Id};
use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::guard::{BLOCKED_TEXT, title_allowed};
use crate::upstream::{TitleInfo, Upstream, UpstreamError};

/// One new request, as the Swiftly API receives it.
pub struct NewRequest<'a> {
    pub movie: bool,
    pub tmdb_id: i64,
    pub seasons: Option<Vec<u32>>,
    pub is4k: bool,
    pub profile_id: Option<i64>,
    pub root_folder: Option<&'a str>,
    pub tags: &'a [i64],
}

fn external(_: UpstreamError) -> EngineError {
    EngineError::External {
        provider: "seerr".into(),
    }
}

fn lift(e: UpstreamError) -> EngineError {
    match e {
        UpstreamError::Missing => EngineError::NotFound,
        UpstreamError::Engine(e) => e,
        other => external(other),
    }
}

/// What a Seerr answer other than success means for the caller.
fn failed(status: u16) -> EngineError {
    match status {
        401 | 403 => EngineError::Denied("the request service refused this request"),
        404 => EngineError::NotFound,
        400 | 409 | 422 => {
            EngineError::invalid("request", "the request service did not accept this request")
        }
        _ => external(UpstreamError::Bad),
    }
}

/// Seerr's status numbers as the one state of the Swiftly API.
fn state_of(status: i64, media_status: i64) -> &'static str {
    match status {
        1 => "pending",
        3 => "declined",
        4 => "failed",
        5 => "available",
        _ => match media_status {
            5 => "available",
            4 => "partially_available",
            3 => "processing",
            _ => "approved",
        },
    }
}

/// A Seerr request as this person reads it: [`map_request`], and for administrators `userName`, where Seerr's answer
/// has it. Who else may approve only Seerr knows, so nobody else gets a name.
fn row_for(session: &Session, r: &Value, info: &TitleInfo) -> Value {
    let mut v = map_request(r, info);
    let admin = session.user.policy.is_administrator && !session.device.pin_login;
    let name = r.pointer("/requestedBy/displayName");
    if let Some(n) = name
        .and_then(Value::as_str)
        .filter(|n| admin && !n.is_empty())
    {
        v["userName"] = json!(n);
    }
    v
}

/// A Seerr request in the Swiftly request form (`requests::request_json`).
fn map_request(r: &Value, info: &TitleInfo) -> Value {
    let int = |v: &Value| v.as_i64();
    let state = state_of(
        r.get("status").and_then(int).unwrap_or(1),
        r.pointer("/media/status").and_then(int).unwrap_or(1),
    );
    let by = r
        .pointer("/requestedBy/jellyfinUserId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            r.pointer("/requestedBy/id")
                .and_then(int)
                .map(|n| n.to_string())
        });
    let seasons: Vec<Value> = r
        .get("seasons")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let n = s.get("seasonNumber").and_then(int)?;
                    let st = s.get("status").and_then(int).unwrap_or(1);
                    Some(json!({"season": n, "state": state_of(2, st), "episodes": []}))
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": r.get("id").and_then(int).map(|n| n.to_string()),
        "kind": if r.get("type").and_then(Value::as_str) == Some("tv") { "tv" } else { "movie" },
        "state": state,
        "title": info.title,
        "year": info.year,
        "poster": info.poster,
        "is4k": r.get("is4k").and_then(Value::as_bool).unwrap_or(false),
        "tmdbId": r.pointer("/media/tmdbId").and_then(int),
        "tvdbId": r.pointer("/media/tvdbId").and_then(int),
        "userId": by,
        "approvedBy": Value::Null,
        "progress": Value::Null,
        "error": Value::Null,
        "profileId": r.get("profileId").and_then(int),
        "rootFolder": r.get("rootFolder"),
        "tags": r.get("tags").cloned().unwrap_or_else(|| json!([])),
        "seriesType": Value::Null,
        "createdAt": r.get("createdAt"),
        "updatedAt": r.get("updatedAt"),
        "seasons": seasons,
    })
}

async fn account(up: &Upstream, session: &Session, ids: &[Id]) -> Result<i64, EngineError> {
    let u = &session.user;
    up.seerr_user(u.id, &u.name, ids).await.map_err(lift)
}

/// May single seasons be asked for? Seerr leaves that to whoever sends the request. No answer: as if they may.
async fn single_seasons(up: &Upstream, who: i64) -> bool {
    let v = up
        .call_json(reqwest::Method::GET, "/settings/public", who, None)
        .await;
    v.ok()
        .and_then(|(_, v)| v.get("partialRequestsEnabled")?.as_bool())
        .unwrap_or(true)
}

/// `POST /requests` while Seerr holds the requests.
pub async fn create_request(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    n: NewRequest<'_>,
) -> Result<Value, EngineError> {
    let who = account(up, session, ids).await?;
    let policy = &session.user.policy;
    let (ok, info) = title_allowed(up, policy, n.movie, n.tmdb_id, who)
        .await
        .map_err(lift)?;
    if !ok {
        tracing::info!(user = %session.user.id, "request above the age limit refused");
        return Err(EngineError::Denied(BLOCKED_TEXT));
    }
    let mut body = json!({
        "mediaType": if n.movie { "movie" } else { "tv" },
        "mediaId": n.tmdb_id,
        "is4k": n.is4k,
    });
    if !n.movie {
        body["seasons"] = match n.seasons {
            Some(s) if single_seasons(up, who).await => json!(s),
            _ => json!("all"),
        };
    }
    if let Some(p) = n.profile_id {
        body["profileId"] = json!(p);
    }
    if let Some(r) = n.root_folder {
        body["rootFolder"] = json!(r);
    }
    if !n.tags.is_empty() {
        body["tags"] = json!(n.tags);
    }
    let (status, v) = up
        .call_json(reqwest::Method::POST, "/request", who, Some(body))
        .await
        .map_err(lift)?;
    if !status.is_success() {
        return Err(failed(status.as_u16()));
    }
    Ok(row_for(session, &v, &info))
}

/// The filter of `GET /requests`.
pub struct ListArgs {
    pub state: Option<&'static str>,
    pub mine: bool,
    pub limit: u32,
    pub offset: u32,
}

/// Title lookups for one answer, and the time all of them may take (the rest shows no title).
const MAX_LOOKUPS: usize = 20;
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);
const SCAN_PAGE: usize = 100;
const SCAN_PAGES: usize = 10;

fn state_row(r: &Value) -> &'static str {
    state_of(
        r.get("status").and_then(Value::as_i64).unwrap_or(1),
        r.pointer("/media/status")
            .and_then(Value::as_i64)
            .unwrap_or(1),
    )
}

/// Title facts for rows, at most `MAX_LOOKUPS` of them and within `DEADLINE`.
async fn infos(up: &Upstream, who: i64, rows: &[Value]) -> Vec<TitleInfo> {
    let wanted: Vec<(bool, Option<i64>)> = rows
        .iter()
        .enumerate()
        .map(|(n, r)| {
            let movie = r.get("type").and_then(Value::as_str) != Some("tv");
            let id = r.pointer("/media/tmdbId").and_then(Value::as_i64);
            (movie, id.filter(|_| n < MAX_LOOKUPS))
        })
        .collect();
    let lookups = wanted.into_iter().map(|(movie, id)| async move {
        match id {
            Some(id) => up.title_info(movie, id, who).await.ok(),
            None => None,
        }
    });
    let deadline = tokio::time::Instant::now() + DEADLINE;
    let mut stream = futures_util::stream::iter(lookups).buffered(8);
    let mut out = Vec::new();
    while let Ok(Some(i)) = tokio::time::timeout_at(deadline, stream.next()).await {
        out.push(i.unwrap_or_default());
    }
    out.resize(rows.len(), TitleInfo::default());
    out
}

/// `GET /requests` while Seerr holds the requests: `{"requests": [...]}`. Without a state one
/// page is read from Seerr; with one, Seerr's pages are read until the wanted page is full.
pub async fn list_requests(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    a: ListArgs,
) -> Result<Value, EngineError> {
    let who = account(up, session, ids).await?;
    let limit = a.limit.clamp(1, 100) as usize;
    let offset = a.offset as usize;
    let mine = if a.mine {
        format!("&requestedBy={who}")
    } else {
        String::new()
    };
    let read = |take: usize, skip: usize, filter: Option<&str>| {
        let f = filter.map(|f| format!("&filter={f}")).unwrap_or_default();
        let path = format!("/request?take={take}&skip={skip}&sort=added{f}{mine}");
        async move {
            let (status, v) = up
                .call_json(reqwest::Method::GET, &path, who, None)
                .await
                .map_err(lift)?;
            if !status.is_success() {
                return Err(failed(status.as_u16()));
            }
            Ok(v.get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default())
        }
    };
    let rows: Vec<Value> = match a.state {
        None => read(limit, offset, None).await?,
        Some(want) => {
            // Seerr's own filter is exact only for these two; the rest is cut here.
            let server = matches!(want, "pending" | "failed").then_some(want);
            let mut found: Vec<Value> = Vec::new();
            for page in 0..SCAN_PAGES {
                let chunk = read(SCAN_PAGE, page * SCAN_PAGE, server).await?;
                let n = chunk.len();
                found.extend(chunk.into_iter().filter(|r| state_row(r) == want));
                if n < SCAN_PAGE || found.len() >= offset + limit {
                    break;
                }
            }
            found.into_iter().skip(offset).take(limit).collect()
        }
    };
    let rows = limit_by_age(up, session, who, rows).await;
    let facts = infos(up, who, &rows).await;
    let out: Vec<Value> = rows
        .iter()
        .zip(&facts)
        .map(|(r, i)| row_for(session, r, i))
        .collect();
    Ok(json!({"requests": out}))
}

/// For a user with an age limit, rows of titles above it are left out.
async fn limit_by_age(up: &Upstream, session: &Session, who: i64, rows: Vec<Value>) -> Vec<Value> {
    let policy = &session.user.policy;
    if !policy.limits_external_titles() {
        return rows;
    }
    crate::guard::keep_allowed(up, policy, who, Some(true), rows).await
}

fn number(id: &str) -> Result<i64, EngineError> {
    id.parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(EngineError::NotFound)
}

/// What can be done to one request.
pub enum Action {
    Get,
    Approve,
    Decline,
    Retry,
}

/// `GET` and the three state changes of one request, as the user's Seerr account (Seerr checks
/// the rights).
pub async fn act_on_request(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    id: &str,
    action: Action,
) -> Result<Value, EngineError> {
    let n = number(id)?;
    let who = account(up, session, ids).await?;
    let limited = matches!(action, Action::Get) && session.user.policy.limits_external_titles();
    let (method, path) = match action {
        Action::Get => (reqwest::Method::GET, format!("/request/{n}")),
        Action::Approve => (reqwest::Method::POST, format!("/request/{n}/approve")),
        Action::Decline => (reqwest::Method::POST, format!("/request/{n}/decline")),
        Action::Retry => (reqwest::Method::POST, format!("/request/{n}/retry")),
    };
    let (status, v) = up.call_json(method, &path, who, None).await.map_err(lift)?;
    if !status.is_success() {
        return Err(failed(status.as_u16()));
    }
    // What the list leaves out is not there by its number either.
    let v = if limited {
        let mut kept = limit_by_age(up, session, who, vec![v]).await;
        kept.pop().ok_or(EngineError::NotFound)?
    } else {
        v
    };
    let movie = v.get("type").and_then(Value::as_str) != Some("tv");
    let info = match v.pointer("/media/tmdbId").and_then(Value::as_i64) {
        Some(t) => up.title_info(movie, t, who).await.unwrap_or_default(),
        None => TitleInfo::default(),
    };
    Ok(row_for(session, &v, &info))
}

pub async fn delete_request(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    id: &str,
) -> Result<(), EngineError> {
    let n = number(id)?;
    let who = account(up, session, ids).await?;
    let (status, _) = up
        .call_json(reqwest::Method::DELETE, &format!("/request/{n}"), who, None)
        .await
        .map_err(lift)?;
    if status.is_success() {
        Ok(())
    } else {
        Err(failed(status.as_u16()))
    }
}

fn card(v: &Value, movie: bool) -> Value {
    let (name, date) = if movie {
        ("title", "releaseDate")
    } else {
        ("name", "firstAirDate")
    };
    let text = |k: &str| v.get(k).and_then(Value::as_str);
    let status = v.pointer("/mediaInfo/status").and_then(Value::as_i64);
    // Seerr tells on every title whether it was asked for, not by whom: a state without an id.
    let asked = match status {
        Some(2) => Some("pending"),
        Some(3) => Some("processing"),
        Some(4) => Some("partially_available"),
        _ => None,
    };
    json!({
        "kind": if movie { "movie" } else { "tv" },
        "tmdbId": v.get("id"),
        "title": text(name).unwrap_or_default(),
        "year": text(date).and_then(|d| d.get(..4)).and_then(|y| y.parse::<i32>().ok()),
        "poster": text("posterPath"),
        "overview": text("overview"),
        "rating": v.get("voteAverage"),
        "inLibrary": status == Some(5),
        "request": asked.map(|state| json!({"id": Value::Null, "state": state})),
    })
}

/// Where a discover call reads from.
pub enum Browse<'a> {
    Search(&'a str, u32),
    Trending,
    Popular(bool),
    Upcoming(bool),
}

/// Search, trending, popular and upcoming from Seerr: `{"results": [cards]}`; titles above the
/// user's age limit are left out.
pub async fn browse(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    what: Browse<'_>,
) -> Result<Value, EngineError> {
    let who = account(up, session, ids).await?;
    let (path, default_movie) = match what {
        Browse::Search(q, page) => {
            if q.trim().is_empty() || q.chars().count() > 200 {
                return Err(EngineError::invalid("q", "use 1 to 200 characters"));
            }
            (
                format!("/search?query={}&page={page}", encode(q.trim())),
                None,
            )
        }
        Browse::Trending => ("/discover/trending".to_owned(), None),
        Browse::Popular(true) => ("/discover/movies".to_owned(), Some(true)),
        Browse::Popular(false) => ("/discover/tv".to_owned(), Some(false)),
        Browse::Upcoming(true) => ("/discover/movies/upcoming".to_owned(), Some(true)),
        Browse::Upcoming(false) => ("/discover/tv/upcoming".to_owned(), Some(false)),
    };
    let (status, v) = up
        .call_json(reqwest::Method::GET, &path, who, None)
        .await
        .map_err(lift)?;
    if !status.is_success() {
        return Err(failed(status.as_u16()));
    }
    let rows = v
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let policy = &session.user.policy;
    let rows = if policy.limits_external_titles() {
        crate::guard::keep_allowed(up, policy, who, default_movie, rows).await
    } else {
        rows
    };
    let cards: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            let movie = match r.get("mediaType").and_then(Value::as_str) {
                Some("movie") => true,
                Some("tv") => false,
                Some(_) => return None,
                None => default_movie?,
            };
            Some(card(r, movie))
        })
        .collect();
    Ok(json!({"results": cards}))
}

/// One title's detail from Seerr; above the user's age limit it is refused.
pub async fn title_detail(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    movie: bool,
    tmdb_id: i64,
) -> Result<Value, EngineError> {
    let who = account(up, session, ids).await?;
    let (ok, _) = title_allowed(up, &session.user.policy, movie, tmdb_id, who)
        .await
        .map_err(lift)?;
    if !ok {
        return Err(EngineError::Denied(BLOCKED_TEXT));
    }
    let path = format!("/{}/{tmdb_id}", if movie { "movie" } else { "tv" });
    let (status, v) = up
        .call_json(reqwest::Method::GET, &path, who, None)
        .await
        .map_err(lift)?;
    if !status.is_success() {
        return Err(failed(status.as_u16()));
    }
    let seasons: Vec<Value> = v
        .get("seasons")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let n = s.get("seasonNumber").and_then(Value::as_i64).filter(|n| *n > 0)?;
                    Some(json!({"number": n, "episodes": s.get("episodeCount").and_then(Value::as_i64).unwrap_or(0)}))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = card(&v, movie);
    out["tvdbId"] = v
        .pointer("/externalIds/tvdbId")
        .cloned()
        .unwrap_or(Value::Null);
    out["seasons"] = json!(seasons);
    out["seasonsHave"] = json!([]);
    if !movie {
        // The seasons above are the numbered ones only.
        out["options"] =
            json!({"partialSeasons": single_seasons(up, who).await, "specials": false});
    }
    Ok(out)
}

/// The episodes of one season from Seerr, in the shape of the built-in service.
pub async fn season_detail(
    up: &Upstream,
    session: &Session,
    ids: &[Id],
    tmdb_id: i64,
    season: u32,
) -> Result<Value, EngineError> {
    let who = account(up, session, ids).await?;
    let (ok, _) = title_allowed(up, &session.user.policy, false, tmdb_id, who)
        .await
        .map_err(lift)?;
    if !ok {
        return Err(EngineError::Denied(BLOCKED_TEXT));
    }
    let path = format!("/tv/{tmdb_id}/season/{season}");
    let (status, v) = up
        .call_json(reqwest::Method::GET, &path, who, None)
        .await
        .map_err(lift)?;
    if !status.is_success() {
        return Err(failed(status.as_u16()));
    }
    let episodes: Vec<Value> = v
        .get("episodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            let number = e.get("episodeNumber").and_then(Value::as_i64).filter(|n| *n > 0)?;
            let mut out = json!({"number": number, "title": e.get("name").and_then(Value::as_str).unwrap_or_default()});
            for (to, from) in [("overview", "overview"), ("airDate", "airDate"), ("still", "stillPath")] {
                if let Some(t) = e.get(from).and_then(Value::as_str).filter(|t| !t.is_empty()) {
                    out[to] = json!(t);
                }
            }
            Some(out)
        })
        .collect();
    Ok(json!({"season": season, "episodes": episodes}))
}

/// Percent-encoding of a query value.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
