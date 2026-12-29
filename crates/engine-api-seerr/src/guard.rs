//! The user's parental limit on the Seerr proxy. Seerr has no age rule of its own, so the engine
//! applies the library's rule (`Policy::allows_external_title`) to what it forwards: a request
//! above the limit is refused, over-limit titles vanish from search, discover and lists, and
//! their details are not served. The rating is Seerr's own (German, then US).

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_domain::{ItemKind, Policy};
use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::upstream::{Call, TitleInfo, Upstream, UpstreamError};

/// Text for the person whose limit stopped a request or a detail.
pub const BLOCKED_TEXT: &str = "This title is rated above your age limit.";

const MAX_BODY: usize = 1024 * 1024;
const MAX_ANSWER: usize = 16 * 1024 * 1024;
/// Rating look-ups in flight at once while a list is filtered.
const LOOKUPS: usize = 8;
/// Titles looked at per list, and the time all of it may take; the rest is left out.
const MAX_LOOKUPS: usize = 40;
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);

fn kind_of(movie: bool) -> ItemKind {
    if movie {
        ItemKind::Movie
    } else {
        ItemKind::Series
    }
}

fn blocked() -> Response {
    (
        StatusCode::FORBIDDEN,
        axum::Json(json!({"status": 403, "message": BLOCKED_TEXT})),
    )
        .into_response()
}

/// Is this one title allowed for the policy? Unreadable answers count as no.
pub async fn title_allowed(
    up: &Upstream,
    policy: &Policy,
    movie: bool,
    id: i64,
    seerr_user: i64,
) -> Result<(bool, TitleInfo), UpstreamError> {
    let info = up.title_info(movie, id, seerr_user).await?;
    let ok = policy.allows_external_title(kind_of(movie), info.certification.as_deref());
    Ok((ok, info))
}

/// What a path asks for, as far as the age rule cares.
enum Shape {
    /// `/movie/{id}...` or `/tv/{id}...`: the title itself must be allowed.
    Title { movie: bool, id: i64 },
    /// A page of titles to filter; `movie` is the kind of entries that carry no `mediaType`.
    List { movie: Option<bool> },
    /// One request (`/request/{n}`): its title must be allowed.
    Request,
    /// Nothing about titles: forwarded as it is.
    Plain,
    /// Under a title area but not a path the engine knows: refused for a user with a limit.
    Unknown,
}

fn shape(path: &str) -> Shape {
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    match seg.as_slice() {
        [k @ ("movie" | "tv"), id, rest @ ..] => {
            let Ok(id) = id.parse::<i64>() else {
                return Shape::Unknown;
            };
            let movie = *k == "movie";
            match rest {
                [] | ["ratings" | "ratingscombined" | "watch_providers"] => {
                    Shape::Title { movie, id }
                }
                ["season", n] if !movie && n.parse::<u32>().is_ok() => Shape::Title { movie, id },
                ["recommendations" | "similar"] => Shape::Title { movie, id },
                _ => Shape::Unknown,
            }
        }
        ["search"] | ["discover", "trending" | "watchlist"] => Shape::List { movie: None },
        ["search", "keyword" | "company"] | ["discover", "genreslider", "movie" | "tv"] => {
            Shape::Plain
        }
        ["discover", "movies", ..] | ["discover", "keyword", _, "movies"] => {
            Shape::List { movie: Some(true) }
        }
        ["discover", "tv", ..] => Shape::List { movie: Some(false) },
        ["person", id] if id.parse::<i64>().is_ok() => Shape::Plain,
        ["person", id, "combined_credits"] if id.parse::<i64>().is_ok() => {
            Shape::List { movie: None }
        }
        ["collection", id] if id.parse::<i64>().is_ok() => Shape::List { movie: None },
        ["user", _, "watchlist"] => Shape::List { movie: None },
        ["watchlist", id] if id.parse::<i64>().is_ok() => Shape::Plain,
        ["request", n] if n.parse::<i64>().is_ok() => Shape::Request,
        ["request", "count"] => Shape::Plain,
        ["request"] => Shape::List { movie: None },
        [
            "movie" | "tv" | "search" | "discover" | "person" | "collection" | "watchlist",
            ..,
        ] => Shape::Unknown,
        _ => Shape::Plain,
    }
}

/// The one spelling of a path that is both checked and forwarded: lower case, one slash between
/// segments, none at the end. Anything percent-encoded is refused (Seerr would decode it).
fn normal(path_and_query: &str) -> Option<(String, String)> {
    let (path, query) = path_and_query
        .split_once('?')
        .map_or((path_and_query, None), |(p, q)| (p, Some(q)));
    if path.contains('%') {
        return None;
    }
    let segs: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let norm = format!("/{}", segs.join("/"));
    let full = match query {
        Some(q) => format!("{norm}?{q}"),
        None => norm.clone(),
    };
    Some((norm, full))
}

/// Forwards `call` for a user with a limit: checks first what can be checked, filters what comes back.
pub async fn forward(up: &Upstream, policy: &Policy, call: Call, seerr_user: i64) -> Response {
    let Some((path, full)) = normal(&call.path_and_query) else {
        return up_bad(StatusCode::BAD_REQUEST, "Bad path.");
    };
    let mut call = call;
    call.path_and_query = full;
    let method = call.method.clone();
    if method == axum::http::Method::POST && (path == "/request" || path == "/watchlist") {
        return guarded_create(up, policy, call, seerr_user).await;
    }
    if method != axum::http::Method::GET {
        return up.forward(call, Some(seerr_user)).await;
    }
    let default_movie = match shape(&path) {
        Shape::Title { movie, id } => {
            match title_allowed(up, policy, movie, id, seerr_user).await {
                Ok((true, _)) => {}
                Ok((false, _)) => return blocked(),
                Err(e) => return e.into_response(),
            }
            match path.rsplit('/').next() {
                Some("recommendations" | "similar") => Some(Some(movie)),
                _ => None,
            }
        }
        Shape::List { movie } => Some(movie),
        Shape::Request => return one_request(up, policy, call, seerr_user).await,
        Shape::Plain => None,
        Shape::Unknown => return blocked(),
    };
    match default_movie {
        Some(m) => filtered(up, policy, call, seerr_user, m).await,
        None => up.forward(call, Some(seerr_user)).await,
    }
}

/// The title a Seerr entry stands for: (is a movie, tmdb id). A request names it in `media`, a
/// watchlist row in `tmdbId`, a search hit in `id`.
fn entry_title(item: &Value, default_movie: Option<bool>) -> Option<(bool, i64)> {
    let kind = item
        .get("mediaType")
        .or_else(|| item.get("type"))
        .and_then(Value::as_str);
    let movie = match (kind, default_movie) {
        (Some("movie"), _) => true,
        (Some("tv"), _) => false,
        (Some(_), _) => return None,
        (None, Some(m)) => m,
        (None, None) => return None,
    };
    let id = item
        .pointer("/media/tmdbId")
        .or_else(|| item.get("tmdbId"))
        .or_else(|| item.get("id"))
        .and_then(Value::as_i64)?;
    Some((movie, id))
}

async fn one_request(up: &Upstream, policy: &Policy, call: Call, seerr_user: i64) -> Response {
    let resp = up.forward(call, Some(seerr_user)).await;
    let (parts, body) = resp.into_parts();
    if !parts.status.is_success() {
        return Response::from_parts(parts, body);
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_ANSWER).await else {
        return UpstreamError::Bad.into_response();
    };
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    match entry_title(&v, Some(true)) {
        Some((movie, id)) => match title_allowed(up, policy, movie, id, seerr_user).await {
            Ok((true, _)) => Response::from_parts(parts, Body::from(bytes)),
            Ok((false, _)) => blocked(),
            Err(e) => e.into_response(),
        },
        None => blocked(),
    }
}

async fn guarded_create(up: &Upstream, policy: &Policy, call: Call, seerr_user: i64) -> Response {
    let Call {
        method,
        path_and_query,
        headers,
        body,
    } = call;
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return up_bad(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large.");
    };
    let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
    let kind = parsed
        .as_ref()
        .and_then(|v| v.get("mediaType"))
        .and_then(Value::as_str);
    let id = parsed
        .as_ref()
        .and_then(|v| v.get("mediaId").or_else(|| v.get("tmdbId")))
        .and_then(Value::as_i64);
    let (Some(kind @ ("movie" | "tv")), Some(id)) = (kind, id) else {
        return up_bad(StatusCode::BAD_REQUEST, "mediaType and mediaId are needed.");
    };
    match title_allowed(up, policy, kind == "movie", id, seerr_user).await {
        Ok((true, _)) => {}
        Ok((false, _)) => return blocked(),
        Err(e) => return e.into_response(),
    }
    let call = Call {
        method,
        path_and_query,
        headers,
        body: Body::from(bytes),
    };
    up.forward(call, Some(seerr_user)).await
}

fn up_bad(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"status": status.as_u16(), "message": message})),
    )
        .into_response()
}

/// Asks Seerr, then drops the entries the policy does not allow.
async fn filtered(
    up: &Upstream,
    policy: &Policy,
    call: Call,
    seerr_user: i64,
    default_movie: Option<bool>,
) -> Response {
    let resp = up.forward(call, Some(seerr_user)).await;
    let (parts, body) = resp.into_parts();
    let json_answer = parts.status.is_success()
        && parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.starts_with("application/json"));
    if !json_answer {
        return Response::from_parts(parts, body);
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_ANSWER).await else {
        return UpstreamError::Bad.into_response();
    };
    let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) else {
        return UpstreamError::Bad.into_response();
    };
    for key in ["results", "parts", "cast", "crew"] {
        let Some(list) = v.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        let items = std::mem::take(list);
        *list = keep_allowed(up, policy, seerr_user, default_movie, items).await;
        if key == "results" {
            // No count of the blocked titles leaks: the totals describe what is shown.
            let n = list.len();
            if let Some(o) = v.as_object_mut() {
                for k in ["totalResults", "totalPages"] {
                    if o.contains_key(k) {
                        o.insert(k.into(), json!(if k == "totalPages" { 1 } else { n }));
                    }
                }
                if let Some(pi) = o.get_mut("pageInfo").and_then(Value::as_object_mut) {
                    pi.insert("results".into(), json!(n));
                    pi.insert("pages".into(), json!(1));
                }
            }
        }
    }
    let mut out = axum::Json(v).into_response();
    *out.status_mut() = parts.status;
    out
}

pub(crate) async fn keep_allowed(
    up: &Upstream,
    policy: &Policy,
    seerr_user: i64,
    default_movie: Option<bool>,
    items: Vec<Value>,
) -> Vec<Value> {
    let checks = items.into_iter().take(MAX_LOOKUPS).map(|item| async move {
        let media = item.get("mediaType").and_then(Value::as_str);
        if matches!(media, Some(m) if m != "movie" && m != "tv") {
            // Not a title (a person, a company): nothing to rate.
            return Some(item);
        }
        let Some((movie, id)) = entry_title(&item, default_movie) else {
            return if media.is_none() && default_movie.is_none() {
                Some(item)
            } else {
                None
            };
        };
        match title_allowed(up, policy, movie, id, seerr_user).await {
            Ok((true, _)) => Some(item),
            // Over the limit, or not readable: out of the list.
            _ => None,
        }
    });
    let deadline = tokio::time::Instant::now() + DEADLINE;
    let mut stream = futures_util::stream::iter(checks).buffered(LOOKUPS);
    let mut out = Vec::new();
    // Whatever is not answered in time stays out (the safe side).
    while let Ok(Some(x)) = tokio::time::timeout_at(deadline, stream.next()).await {
        out.extend(x);
    }
    out
}
