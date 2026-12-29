//! Seerr's entities (user, request, mediaInfo, permissions) built from engine data.

use engine_domain::issues::{Issue, IssueComment};
use engine_domain::requests::{Request, RequestKind, RequestRights, RequestState};
use engine_requests::arr::{QueueItem, Tracked};
use engine_requests::{Actor, IssueView, Requests, TitleStatus};
use serde_json::{Value, json};

use crate::json::{iso, media_id, num};

/// Seerr's permission bits (`server/lib/permissions.ts`) as the numbers the apps read; the one
/// definition is `engine_domain::requests::RequestPerm`.
pub mod perm {
    use engine_domain::requests::RequestPerm as P;
    pub const ADMIN: i64 = P::ADMIN.bits() as i64;
    pub const MANAGE_REQUESTS: i64 = P::MANAGE_REQUESTS.bits() as i64;
    pub const REQUEST: i64 = P::REQUEST.bits() as i64;
    pub const AUTO_APPROVE: i64 = P::AUTO_APPROVE.bits() as i64;
    pub const REQUEST_4K: i64 = P::REQUEST_4K.bits() as i64;
    pub const REQUEST_ADVANCED: i64 = P::REQUEST_ADVANCED.bits() as i64;
    pub const REQUEST_VIEW: i64 = P::REQUEST_VIEW.bits() as i64;
    pub const REQUEST_MOVIE: i64 = P::REQUEST_MOVIE.bits() as i64;
    pub const REQUEST_TV: i64 = P::REQUEST_TV.bits() as i64;
    pub const REQUEST_4K_MOVIE: i64 = P::REQUEST_4K_MOVIE.bits() as i64;
    pub const REQUEST_4K_TV: i64 = P::REQUEST_4K_TV.bits() as i64;
    pub const AUTO_APPROVE_MOVIE: i64 = P::AUTO_APPROVE_MOVIE.bits() as i64;
    pub const AUTO_APPROVE_TV: i64 = P::AUTO_APPROVE_TV.bits() as i64;
}

/// The `permissions` number of a Seerr user: the stored bits; an administrator also carries
/// `ADMIN` (Seerr lets it override every other bit).
pub fn permissions(r: &RequestRights, admin: bool) -> i64 {
    let bits = if admin {
        RequestRights::admin().perm
    } else {
        r.perm
    };
    i64::from(bits.bits())
}

pub fn user_json(id: engine_domain::Id, name: &str, perms: i64) -> Value {
    json!({
        "id": num(id),
        "email": null,
        "username": name,
        "jellyfinUsername": name,
        "displayName": name,
        "avatar": null,
        "permissions": perms,
        "userType": 3,
        "requestCount": 0,
    })
}

/// A user for a request row (permissions are not shown to others).
pub fn brief(svc: &Requests, id: engine_domain::Id) -> Value {
    let name = svc.user_brief(id).map_or_else(String::new, |(n, _)| n);
    user_json(id, &name, 0)
}

/// Seerr's request status numbers.
pub fn request_status(s: RequestState) -> i64 {
    match s {
        RequestState::Pending => 1,
        RequestState::Approved | RequestState::Processing | RequestState::PartiallyAvailable => 2,
        RequestState::Declined => 3,
        RequestState::Failed => 4,
        RequestState::Available => 5,
    }
}

/// Seerr's media status numbers: 1 unknown, 2 pending, 3 processing, 4 partial, 5 available.
fn media_status_of(s: RequestState) -> i64 {
    match s {
        RequestState::Pending => 2,
        RequestState::Approved | RequestState::Processing => 3,
        RequestState::PartiallyAvailable => 4,
        RequestState::Available => 5,
        RequestState::Declined | RequestState::Failed => 1,
    }
}

/// `seasons`: (number, episodes) TMDB lists, when the caller knows them.
pub fn media_info(
    svc: &Requests,
    a: &Actor,
    kind: RequestKind,
    tmdb: i64,
    seasons: Option<&[(u32, u32)]>,
    tvdb: Option<i64>,
) -> Option<Value> {
    let st = svc.title_status(kind, tmdb).ok()?;
    let status = overall(&st, kind, seasons);
    if status == 1 && st.requests.is_empty() {
        return None;
    }
    let mine: Vec<&Request> = st.requests.iter().filter(|r| svc.can_see(a, r)).collect();
    let season_rows: Vec<Value> = match kind {
        RequestKind::Movie => Vec::new(),
        RequestKind::Tv => {
            let mut nums: Vec<u32> = st.seasons_have.iter().map(|h| h.season).collect();
            let asked = || st.requests.iter().flat_map(|r| &r.seasons);
            nums.extend(asked().map(|s| s.season));
            nums.sort_unstable();
            nums.dedup();
            nums.into_iter()
                .map(|n| {
                    let have = st.seasons_have.iter().find(|h| h.season == n);
                    let total = seasons
                        .and_then(|s| s.iter().find(|x| x.0 == n))
                        .map(|x| x.1);
                    let s = match (have, total) {
                        (Some(h), Some(t)) if t > 0 && h.episodes >= t => 5,
                        (Some(_), _) => 4,
                        _ => asked()
                            .find(|s| s.season == n)
                            .map_or(1, |s| media_status_of(s.state)),
                    };
                    json!({"seasonNumber": n, "status": s, "status4k": 1})
                })
                .collect()
        }
    };
    let queue = download_status(svc, &mine);
    Some(json!({
        "id": media_id(kind, tmdb),
        "tmdbId": tmdb,
        "tvdbId": tvdb,
        "mediaType": kind.as_str(),
        "status": status,
        "status4k": 1,
        "requests": mine.iter().map(|r| request_core(svc, r)).collect::<Vec<_>>(),
        "seasons": season_rows,
        "downloadStatus": queue,
        "downloadStatus4k": [],
    }))
}

/// Seerr's `downloadStatus` rows (its DownloadTracker): `externalId`, `size`, `sizeLeft` in bytes,
/// the service's `status` word, `timeLeft` (`HH:MM:SS`), `estimatedCompletionTime`, `title`,
/// `downloadId`. Ours add `progress` (percent) and `stalled` (the service warns: no connections,
/// blocked, unreachable client) so a client need not guess from the status word.
fn download_status(svc: &Requests, mine: &[&Request]) -> Vec<Value> {
    mine.iter()
        .filter(|r| r.state == RequestState::Processing)
        .filter_map(|r| Some(download_row(r, r.progress?, svc.download_of(r.id).as_ref())))
        .collect()
}

fn download_row(r: &Request, p: u8, q: Option<&QueueItem>) -> Value {
    let Some(q) = q else {
        return json!({"size": 100.0, "sizeLeft": 100.0 - f64::from(p), "status": "downloading",
            "title": r.title, "progress": p, "stalled": false});
    };
    json!({
        "externalId": q.arr_id,
        "mediaType": r.kind.as_str(),
        "size": q.size,
        "sizeLeft": q.size_left,
        "status": q.status,
        "timeLeft": q.time_left,
        "estimatedCompletionTime": q.eta,
        "title": q.release.as_deref().unwrap_or(&r.title),
        "downloadId": q.download_id,
        "progress": p,
        "stalled": q.tracked != Tracked::Ok,
        "message": q.message,
    })
}

fn overall(st: &TitleStatus, kind: RequestKind, seasons: Option<&[(u32, u32)]>) -> i64 {
    if st.in_library {
        return match (kind, seasons) {
            (RequestKind::Movie, _) => 5,
            (RequestKind::Tv, Some(t)) => {
                let all = t.iter().filter(|(n, c)| *n > 0 && *c > 0).all(|(n, c)| {
                    st.seasons_have
                        .iter()
                        .any(|h| h.season == *n && h.episodes >= *c)
                });
                if all { 5 } else { 4 }
            }
            (RequestKind::Tv, None) => 4,
        };
    }
    st.requests
        .iter()
        .map(|r| media_status_of(r.state))
        .max()
        .unwrap_or(1)
}

/// A request without its media block (used inside mediaInfo).
fn request_core(svc: &Requests, r: &Request) -> Value {
    json!({
        "id": num(r.id),
        "status": request_status(r.state),
        "type": r.kind.as_str(),
        "is4k": r.is_4k,
        "createdAt": iso(r.created_at),
        "updatedAt": iso(r.updated_at),
        "requestedBy": brief(svc, r.user_id),
    })
}

/// The full request row with its media.
pub fn request_row(svc: &Requests, a: &Actor, r: &Request) -> Value {
    let tmdb = r.tmdb_id.unwrap_or(0);
    let seasons: Vec<(u32, u32)> = r.seasons.iter().map(|s| (s.season, s.episodes)).collect();
    let media = media_info(svc, a, r.kind, tmdb, Some(&seasons), r.tvdb_id).unwrap_or_else(|| {
        json!({"id": media_id(r.kind, tmdb), "tmdbId": tmdb, "tvdbId": r.tvdb_id,
               "mediaType": r.kind.as_str(), "status": 1, "status4k": 1,
               "requests": [], "seasons": [], "downloadStatus": [], "downloadStatus4k": []})
    });
    let mut row = request_core(svc, r);
    row["modifiedBy"] = r.approved_by.map_or(Value::Null, |u| brief(svc, u));
    row["serverId"] = Value::Null;
    row["profileId"] = json!(r.profile_id);
    row["rootFolder"] = json!(r.root_folder);
    row["tags"] = json!(r.tags);
    row["seasons"] = json!(
        r.seasons
            .iter()
            .map(|s| json!({"id": i64::from(s.season), "seasonNumber": s.season, "status": request_status(s.state)}))
            .collect::<Vec<_>>()
    );
    row["media"] = media;
    row
}

fn comment_json(svc: &Requests, c: &IssueComment) -> Value {
    json!({
        "id": num(c.id),
        "message": c.message,
        "user": brief(svc, c.user_id),
        "createdAt": iso(c.created_at),
        "updatedAt": iso(c.updated_at),
    })
}

/// `GET /issueComment/{id}` and the rows inside an issue.
pub fn issue_comment_json(svc: &Requests, c: &IssueComment) -> Value {
    comment_json(svc, c)
}

/// Seerr's issue entity: numbers for type and status, the media, who made and last changed it,
/// and the comments (oldest first).
pub fn issue_json(svc: &Requests, a: &Actor, i: &Issue, comments: &[IssueComment]) -> Value {
    let mut media = media_info(svc, a, i.kind, i.tmdb_id, None, None).unwrap_or_else(|| {
        json!({"id": media_id(i.kind, i.tmdb_id), "tmdbId": i.tmdb_id, "tvdbId": null,
               "mediaType": i.kind.as_str(), "status": 1, "status4k": 1,
               "requests": [], "seasons": [], "downloadStatus": [], "downloadStatus4k": []})
    });
    media["title"] = json!(i.title);
    media["posterPath"] = json!(i.poster);
    json!({
        "id": num(i.id),
        "issueType": i.issue_type.number(),
        "status": i.status.number(),
        "problemSeason": i.season,
        "problemEpisode": i.episode,
        "createdAt": iso(i.created_at),
        "updatedAt": iso(i.updated_at),
        "media": media,
        "createdBy": brief(svc, i.user_id),
        "modifiedBy": i.modified_by.map_or(Value::Null, |u| brief(svc, u)),
        "comments": comments.iter().map(|c| comment_json(svc, c)).collect::<Vec<_>>(),
    })
}

pub fn issue_view_json(svc: &Requests, a: &Actor, v: &IssueView) -> Value {
    issue_json(svc, a, &v.issue, &v.comments)
}
