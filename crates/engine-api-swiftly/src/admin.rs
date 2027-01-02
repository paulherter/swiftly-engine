//! The web admin (Übersicht, Mediatheken, Personen): what is playing now, library counts and
//! the people with their devices and limits. Every route is administrator only.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_domain::{Id, ItemKind, ItemQuery, LibraryKind, SortField, SortOrder};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{V1State, blocking};

/// Kinds that stand for a library on the Mediatheken page (`kinds` of its top level).
fn shown_kinds(k: LibraryKind) -> Vec<ItemKind> {
    match k {
        LibraryKind::Movies => vec![ItemKind::Movie],
        LibraryKind::Shows => vec![ItemKind::Series],
        LibraryKind::Music => vec![ItemKind::Album],
        LibraryKind::Videos => vec![ItemKind::Video],
        LibraryKind::Photos => vec![ItemKind::Photo, ItemKind::PhotoAlbum, ItemKind::Video],
        _ => vec![ItemKind::Movie, ItemKind::Series],
    }
}

fn count_of(
    c: &engine_core::Core,
    s: &engine_core::Session,
    lib: Id,
    kinds: Vec<ItemKind>,
    limit: u32,
) -> engine_domain::Result<(u64, Vec<Value>)> {
    let page = c.items(
        s,
        ItemQuery {
            library: Some(lib),
            kinds,
            recursive: true,
            sort: vec![(SortField::SortName, SortOrder::Ascending)],
            limit,
            hide_missing: true,
            ..ItemQuery::default()
        },
    )?;
    Ok((
        page.total.unwrap_or(0),
        page.items
            .iter()
            .map(|v| {
                json!({
                    "id": v.row.id,
                    "title": v.row.title,
                    "imageTag": crate::map::image_refs(&v.images).get("primary").map(|r| r.tag.clone()),
                })
            })
            .collect(),
    ))
}

/// How many titles of one kind there are in all: the same query and the same rule (present, visible,
/// one title that sits in two libraries counted once) as the library boards behind `GET /items`.
/// Summing per-library counts instead counted a title of two libraries twice.
fn title_total(
    c: &engine_core::Core,
    s: &engine_core::Session,
    kind: ItemKind,
) -> engine_domain::Result<u64> {
    let page = c.items(
        s,
        ItemQuery {
            kinds: vec![kind],
            recursive: true,
            limit: 1,
            hide_missing: true,
            ..ItemQuery::default()
        },
    )?;
    Ok(page.total.unwrap_or(0))
}

/// What the "Wiedergaben" card of the admin overview says about one item: an episode has season and
/// episode, a track has artist and album, nothing else carries either (a track's numbers are disc and track).
fn playing_labels(
    kind: ItemKind,
    numbers: Option<engine_domain::Numbers>,
    artist: Option<&str>,
    album: Option<&str>,
) -> Value {
    if kind == ItemKind::Track {
        json!({ "artist": artist, "album": album })
    } else if kind == ItemKind::Episode {
        json!({ "season": numbers.and_then(|n| n.season), "episode": numbers.and_then(|n| n.episode) })
    } else {
        json!({})
    }
}

/// `GET /admin/libraries`: every library with its count and up to four item ids (`sample`) for the cover mosaic;
/// `folders` are its paths as the server sees them; `samples` carries the same items with title and primary image tag (null = no picture, so none is asked for).
pub async fn libraries(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let mut out = Vec::new();
        for l in c.allowed_libraries(&s)? {
            let (count, samples) = count_of(c, &s, l.id, shown_kinds(l.kind), 4)?;
            let sample: Vec<Value> = samples.iter().map(|x| x["id"].clone()).collect();
            out.push(json!({
                "id": l.id,
                "name": l.name,
                "kind": l.kind.as_str(),
                "count": count,
                "folders": l.roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>(),
                "sample": sample,
                "samples": samples,
                "scanState": crate::map::library(&l).scan_state,
            }));
        }
        Ok(out)
    })
    .await?;
    Ok(Json(json!({ "libraries": out })))
}

/// `GET /admin/overview`: totals, what is playing now, and how many requests wait.
pub async fn overview(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let (movies, series, tracks) = (
            title_total(c, &s, ItemKind::Movie)?,
            title_total(c, &s, ItemKind::Series)?,
            title_total(c, &s, ItemKind::Track)?,
        );
        let mut playing = Vec::new();
        for sv in c.sessions(&s, None)? {
            let Some((np, item)) = sv.now_playing else {
                continue;
            };
            let nums = item.row.numbers;
            let pictures = crate::map::image_refs(&item.images);
            let mut row = json!({
                "id": sv.device.id,
                "user": sv.user_name,
                "device": sv.device.name,
                "client": sv.device.app,
                "ip": sv.device.last_ip,
                "itemId": item.row.id,
                "imageTag": pictures.get("primary").map(|r| r.tag.clone()),
                "hasBackdrop": pictures.contains_key("backdrop"),
                "title": item.series.as_ref().map_or(item.row.title.clone(), |(_, n)| n.clone()),
                "episodeTitle": item.series.as_ref().map(|_| item.row.title.clone()),
                "year": item.row.year,
                "positionMs": np.position_ms,
                "runtimeMs": item.row.runtime_ms,
                "paused": np.extra.paused,
                "method": np.extra.method,
            });
            if let (Some(row), Some(extra)) = (
                row.as_object_mut(),
                playing_labels(
                    item.row.kind,
                    nums,
                    item.music
                        .as_ref()
                        .and_then(|m| m.artist.as_ref())
                        .map(|a| a.1.as_str()),
                    item.music
                        .as_ref()
                        .and_then(|m| m.album.as_ref())
                        .map(|a| a.1.as_str()),
                )
                .as_object()
                .cloned(),
            ) {
                row.extend(extra);
            }
            playing.push(row);
        }
        Ok(json!({
            "counts": { "movies": movies, "series": series, "tracks": tracks },
            "playing": playing,
            // Who watches a channel reports no title and is not in `playing`.
            "liveTv": c.live_viewers(),
            // A non-Swiftly client came while transcoding is off: the web UI offers the switch.
            "transcodingHint": c.transcoding_hint(),
            "transcodingEnabled": c.transcoding_enabled(),
        }))
    })
    .await?;
    Ok(Json(v))
}

/// `GET /admin/users`: everybody with limits and signed-in devices.
pub async fn users(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let users = c.admin_users(&s)?;
        let devices = c.devices(&s)?;
        let locks = c.admin_locks(&s)?;
        let rows = users
            .iter()
            .map(|u| {
                let devs: Vec<Value> = devices
                    .iter()
                    .filter(|(d, _)| d.user_id == u.id)
                    .map(|(d, _)| json!({"id": d.id, "name": d.name, "app": d.app, "lastSeenAt": d.last_seen_at}))
                    .collect();
                json!({
                    "id": u.id,
                    "name": u.name,
                    "isAdmin": u.policy.is_administrator,
                    "isDisabled": u.policy.is_disabled,
                    // Left out of the sign-in page's list; the name still signs in.
                    "isHidden": u.policy.is_hidden,
                    "enableMediaPlayback": u.policy.enable_media_playback,
                    "enableTranscoding": u.policy.enable_transcoding,
                    "enableRemoteAccess": u.policy.enable_remote_access,
                    "parentalRating": u.policy.parental_rating,
                    "blockUnratedItems": u.policy.unrated_groups().iter().map(|k| k.name()).collect::<Vec<_>>(),
                    "remoteBitrateLimit": u.policy.remote_client_bitrate_limit,
                    "enableContentDeletion": u.policy.enable_content_deletion,
                    "contentDeletionLibraries": u.policy.enable_content_deletion_from_folders,
                    "enableLiveTvManagement": u.policy.enable_live_tv_management,
                    "enableLiveTvAccess": u.policy.enable_live_tv_access,
                    "enableContentDownloading": u.policy.enable_content_downloading,
                    "maxActiveSessions": u.policy.max_active_sessions,
                    "loginAttemptsBeforeLockout": u.policy.login_attempts_before_lockout,
                    "syncPlayAccess": u.policy.sync_play_access.name(),
                    "blockedTags": u.policy.blocked_tags,
                    "allowedTags": u.policy.allowed_tags,
                    "accessSchedules": u.policy.access_schedules.iter().map(|a| json!({
                        "day": a.day_of_week.name(),
                        "startMinute": a.start_minute,
                        "endMinute": a.end_minute,
                    })).collect::<Vec<_>>(),
                    "enableAllDevices": u.policy.enable_all_devices,
                    "enabledDevices": u.policy.enabled_devices,
                    "libraries": (!u.policy.enable_all_folders).then(|| u.policy.enabled_folders.clone()),
                    "lastLoginAt": u.last_login_at,
                    "hasAvatar": c.avatar(u.id).is_some(),
                    // Invited and has not set a password yet.
                    "passwordMissing": u.password_missing(),
                    // Unix ms while sign-in is locked after wrong passwords, else null.
                    "lockedUntil": locks.get(&u.id),
                    "devices": devs,
                })
            })
            .collect::<Vec<_>>();
        Ok((rows, c.schedule_zone(), c.schedule_zone_chosen()))
    })
    .await?;
    let (out, zone, chosen) = out;
    // `timeZone`: the server's clock zone, in which every person's schedule runs. While nobody chose
    // it (`timeZoneChosen`), an app sends its own with the first hours.
    Ok(Json(
        json!({ "users": out, "timeZone": zone, "timeZoneChosen": chosen }),
    ))
}

/// `GET /admin/tags`: the tags in the library (lower case, sorted), as suggestions for the tag
/// lists of a person.
pub async fn tags(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let tags = blocking(&st.core, move |c| c.library_tags(&s)).await?;
    Ok(Json(json!({ "tags": tags })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewUserBody {
    name: String,
    #[serde(default)]
    password: Option<String>,
}

/// `POST /admin/users`: a new person (no password = they set none yet and cannot sign in).
pub async fn create_user(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<NewUserBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let u = blocking(&st.core, move |c| {
        c.create_user(&s, &b.name, b.password.as_deref())
    })
    .await?;
    Ok(Json(json!({"id": u.id, "name": u.name})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyPatch {
    is_disabled: Option<bool>,
    /// Not in the list of the sign-in page (Jellyfin's `IsHidden`); signing in by name still works.
    is_hidden: Option<bool>,
    enable_media_playback: Option<bool>,
    enable_transcoding: Option<bool>,
    enable_remote_access: Option<bool>,
    /// An age limit such as `PG-13`; an empty text removes it.
    parental_rating: Option<String>,
    /// Item groups hidden while they have no rating (`Movie`, `Series`, `Music`, ...); an empty
    /// list turns it off.
    block_unrated_items: Option<Vec<String>>,
    /// Streaming cap in bit/s outside the LAN; 0 removes it (the server default applies).
    remote_bitrate_limit: Option<u32>,
    /// Which libraries the person sees (only when `all_libraries` is not true).
    libraries: Option<Vec<Id>>,
    /// `true` lifts a restriction: the person sees every library.
    all_libraries: Option<bool>,
    /// May delete items and their files.
    enable_content_deletion: Option<bool>,
    /// Libraries whose items the person may delete without the general right.
    content_deletion_libraries: Option<Vec<Id>>,
    /// Jellyfin policy field kept for clients; nothing records, so it has no effect.
    enable_live_tv_management: Option<bool>,
    /// May watch Live TV (an administrator always may).
    enable_live_tv_access: Option<bool>,
    /// May download the original files.
    enable_content_downloading: Option<bool>,
    /// Most devices signed in at once; 0 = no limit.
    max_active_sessions: Option<u32>,
    /// Wrong passwords before a 15 minute lock; -1 = never lock by count, 0 = the default (3).
    login_attempts_before_lockout: Option<i32>,
    /// Watching together: `CreateAndJoinGroups`, `JoinGroups` or `None`.
    sync_play_access: Option<String>,
    /// Items with one of these tags are hidden.
    blocked_tags: Option<Vec<String>>,
    /// With entries: only items with one of these tags show.
    allowed_tags: Option<Vec<String>>,
    /// The hours the person may use the server; an empty list means always.
    access_schedules: Option<Vec<ScheduleBody>>,
    /// The zone the hours of everybody run in from now on, for instance `America/New_York`. A name
    /// the server does not know changes nothing.
    time_zone: Option<String>,
    enable_all_devices: Option<bool>,
    /// Device ids allowed while `enable_all_devices` is false.
    enabled_devices: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleBody {
    /// `Monday` ... `Sunday`, `Everyday`, `Weekday` or `Weekend`.
    day: String,
    /// Minutes since midnight, 0 to 1440, inclusive.
    start_minute: u32,
    end_minute: u32,
}

/// `PATCH /admin/users/{id}`: only the named limits change; the role never does here ([`set_role`]).
pub async fn patch_user(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<PolicyPatch>,
) -> Result<Json<Value>, ApiError> {
    if b.parental_rating
        .as_ref()
        .is_some_and(|r| r.chars().count() > 16)
    {
        return Err(invalid("parentalRating is too long"));
    }
    let s = a.session;
    let zone = b.time_zone.clone();
    let edit = move |p: &mut engine_domain::Policy| -> engine_domain::Result<()> {
        if let Some(v) = b.is_disabled {
            p.is_disabled = v;
        }
        if let Some(v) = b.is_hidden {
            p.is_hidden = v;
        }
        if let Some(v) = b.enable_media_playback {
            p.enable_media_playback = v;
        }
        if let Some(v) = b.enable_transcoding {
            p.enable_transcoding = v;
        }
        if let Some(v) = b.enable_remote_access {
            p.enable_remote_access = v;
        }
        let limit = b.parental_rating.map(|r| (!r.is_empty()).then_some(r));
        let mut groups = None;
        if let Some(names) = b.block_unrated_items {
            let mut kinds: Vec<engine_domain::UnratedItem> = Vec::new();
            for n in &names {
                let k = engine_domain::UnratedItem::from_name(n).ok_or_else(|| {
                    engine_domain::EngineError::invalid(
                        "blockUnratedItems",
                        format!("unknown group {n:?}"),
                    )
                })?;
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
            groups = Some(kinds);
        }
        p.set_parental(limit, groups);
        if let Some(n) = b.remote_bitrate_limit {
            p.remote_client_bitrate_limit = n;
        }
        if b.all_libraries == Some(true) {
            p.enable_all_folders = true;
            p.enabled_folders.clear();
        } else if let Some(l) = b.libraries {
            p.enable_all_folders = false;
            p.enabled_folders = l;
        }
        if let Some(v) = b.enable_content_deletion {
            p.enable_content_deletion = v;
        }
        if let Some(v) = b.enable_live_tv_management {
            p.enable_live_tv_management = v;
        }
        if let Some(v) = b.enable_live_tv_access {
            p.enable_live_tv_access = v;
        }
        if let Some(v) = b.enable_content_downloading {
            p.enable_content_downloading = v;
        }
        if let Some(v) = b.content_deletion_libraries {
            p.enable_content_deletion_from_folders = v;
        }
        if let Some(v) = b.max_active_sessions {
            p.max_active_sessions = v;
        }
        if let Some(v) = b.sync_play_access {
            p.sync_play_access = engine_domain::SyncPlayAccess::from_name(&v).ok_or_else(|| {
                engine_domain::EngineError::invalid("syncPlayAccess", "unknown value")
            })?;
        }
        if let Some(n) = b.login_attempts_before_lockout {
            p.login_attempts_before_lockout = match n {
                ..=-1 => -1,
                0 => 3,
                n => n,
            };
        }
        if let Some(v) = b.blocked_tags {
            p.blocked_tags = clean_tags(v);
        }
        if let Some(v) = b.allowed_tags {
            p.allowed_tags = clean_tags(v);
        }
        if let Some(list) = b.access_schedules {
            let mut out = Vec::new();
            for e in list {
                let day = engine_domain::ScheduleDay::from_name(&e.day).ok_or_else(|| {
                    engine_domain::EngineError::invalid("accessSchedules", "unknown day")
                })?;
                if e.start_minute > 1440 || e.end_minute > 1440 {
                    return Err(engine_domain::EngineError::invalid(
                        "accessSchedules",
                        "minutes are 0 to 1440",
                    ));
                }
                out.push(engine_domain::AccessSchedule {
                    day_of_week: day,
                    start_minute: e.start_minute,
                    end_minute: e.end_minute,
                });
            }
            p.access_schedules = out;
        }
        if let Some(v) = b.enable_all_devices {
            p.enable_all_devices = v;
        }
        if let Some(v) = b.enabled_devices {
            p.enabled_devices = clean_tags(v);
        }
        Ok(())
    };
    blocking(&st.core, move |c| {
        c.edit_policy(&s, id, edit)?;
        if let Some(z) = zone
            && let Err(e) = c.set_schedule_zone(&s, &z)
        {
            tracing::warn!(error = %e, "the time zone stays as it is");
        }
        Ok(())
    })
    .await?;
    Ok(Json(json!({"saved": true})))
}

/// Trimmed, without empty entries or duplicates (tags and device ids).
fn clean_tags(v: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in v {
        let t = t.trim().to_owned();
        if !t.is_empty() && t.len() <= 128 && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// `POST /admin/users/{id}/unlock`: ends every sign-in lock of a person at once.
pub async fn unlock_user(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.admin_unlock_user(&s, id)).await?;
    Ok(Json(json!({"unlocked": true})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserPasswordBody {
    /// The new password, at least 8 characters.
    password: String,
}

/// `POST /admin/users/{id}/password`: a new password for somebody else; every device of that
/// person is signed out and a sign-in lock ends. The own one changes with `POST /me/password`.
pub async fn set_user_password(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<UserPasswordBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.admin_set_password(&s, id, &b.password)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleBody {
    administrator: bool,
}

/// `PUT /admin/users/{id}/role`: makes somebody else an administrator or takes that back. Never the
/// own account, never without a password, never a locked one.
pub async fn set_role(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<RoleBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.set_administrator(&s, id, b.administrator)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /admin/users/{id}/devices/{device}`: ends one sign-in of a person (`devices[].id` of
/// `GET /admin/users`); other people on that device stay signed in.
pub async fn sign_out_device(
    State(st): State<V1State>,
    a: Authed,
    V1Path((id, device)): V1Path<(Id, Id)>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.sign_out_device(&s, id, device)).await?;
    Ok(Json(json!({"signedOut": true})))
}

/// `DELETE /admin/users/{id}`: never yourself, never the last administrator.
pub async fn delete_user(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.delete_user(&s, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

// ---- API keys (Radarr, Sonarr, Seerr and other apps that connect with a key) ----

fn key_json(k: &engine_domain::ApiKey) -> Value {
    json!({
        "id": k.id,
        "name": k.name,
        "createdAt": k.created_at,
        "lastUsedAt": k.last_used_at,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityParams {
    /// Paging cursor from the last answer (`o<offset>`).
    cursor: Option<String>,
    /// Page size, 1 to 500, default 100.
    limit: Option<u32>,
    /// Only lines at or after this time (Unix ms).
    since: Option<i64>,
    /// `true`: only lines with a person, `false`: only lines without one.
    has_user: Option<bool>,
}

/// `GET /admin/activity`: the activity log, newest first (kept 90 days).
pub async fn activity(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<ActivityParams>,
) -> Result<Json<Value>, ApiError> {
    let start = match p.cursor.as_deref() {
        None | Some("") => 0,
        Some(c) => c
            .strip_prefix('o')
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| *n <= 10_000_000)
            .ok_or_else(|| invalid("cursor is not valid"))?,
    };
    let limit = p.limit.unwrap_or(100).clamp(1, 500);
    let q = engine_domain::ActivityQuery {
        start,
        limit,
        min_at: p.since,
        has_user: p.has_user,
    };
    let s = a.session;
    let (rows, total) = blocking(&st.core, move |c| c.activity(&s, q)).await?;
    let next = u64::from(start) + rows.len() as u64;
    let entries: Vec<Value> = rows
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "at": e.at,
                "type": e.kind,
                "name": e.name,
                "overview": e.overview,
                "severity": e.severity,
                "userId": e.user_id,
                "itemId": e.item_id,
            })
        })
        .collect();
    Ok(Json(json!({
        "entries": entries,
        "total": total,
        "nextCursor": (next < total).then(|| format!("o{next}")),
    })))
}

/// `GET /admin/api-keys`: the keys without their secret (only the hash is stored).
pub async fn api_keys(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let list = blocking(&st.core, move |c| c.api_keys(&s)).await?;
    Ok(Json(
        json!({ "keys": list.iter().map(key_json).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewKey {
    name: String,
}

/// `POST /admin/api-keys {name}`: the secret is in this answer once and never again.
pub async fn api_key_create(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<NewKey>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let (row, key) = blocking(&st.core, move |c| c.create_api_key(&s, &b.name)).await?;
    let mut v = key_json(&row);
    v["key"] = json!(key.expose());
    Ok(Json(v))
}

/// `DELETE /admin/api-keys/{id}`.
pub async fn api_key_delete(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.revoke_api_key(&s, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

fn header_text(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.chars().take(200).collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerIdBody {
    server_id: String,
}

/// `PUT /admin/server-id {serverId}`: takes over the id of the old Jellyfin (32 hex digits, dashes
/// allowed) so the apps keep their saved server. 409 `server_id_locked` once another device has
/// signed in. The new id counts at once.
pub async fn put_server_id(
    State(st): State<V1State>,
    a: Authed,
    V1Json(body): V1Json<ServerIdBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let id = Id::from_hex(body.server_id.trim())
        .map_err(|_| invalid("Das ist keine Server-ID: erwartet werden 32 Hexziffern."))?;
    blocking(&st.core, move |c| c.set_server_id(&s, id)).await?;
    Ok(Json(json!({
        "serverId": id.to_string(),
        "restartRequired": false,
    })))
}

/// `GET /admin/server`: version, the address for other devices at home (`null` when unknown) and whether this request came through a proxy.
pub async fn server(
    State(st): State<V1State>,
    lan: Option<axum::Extension<crate::lan::LanConfig>>,
    a: Authed,
    parts: axum::http::request::Parts,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let headers = &parts.headers;
    let host = header_text(headers, "host");
    let port = host
        .as_deref()
        .and_then(|h| h.rsplit_once(':'))
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .unwrap_or(80);
    let lan = lan.map(|e| e.0).unwrap_or_default();
    let lan_url = crate::lan::home_url(
        headers,
        Some(engine_api_jellyfin::extract::socket_ip(&parts)),
        &lan,
        &crate::lan::Network::read(),
    );
    let forwarded_for = header_text(headers, "x-forwarded-for").is_some();
    let forwarded_proto = header_text(headers, "x-forwarded-proto");
    Ok(Json(json!({
        "name": st.core.server_name(),
        "suggestedName": st.core.suggested_server_name(),
        "version": st.info.version,
        "startedAt": st.info.started_at,
        "port": port,
        "lanUrl": lan_url,
        "proxy": {
            "seen": forwarded_for || forwarded_proto.is_some(),
            "forwardedHost": header_text(headers, "x-forwarded-host"),
            "forwardedProto": forwarded_proto,
        },
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerBody {
    /// 1 to 64 characters.
    name: String,
}

/// `PATCH /admin/server`: what the server is called in the apps, on the network and in webhooks.
pub async fn rename_server(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<ServerBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let name = blocking(&st.core, move |c| c.set_server_name(&s, &b.name)).await?;
    Ok(Json(json!({ "name": name })))
}

/// `GET /admin/support-bundle`: one JSON file to attach to a bug report: version, the settings
/// without secrets, health and the hardware report, and the last 500 log lines (keys, tokens and
/// passwords masked). No password hashes or tokens; the log can name folders and titles.
pub async fn support_bundle(
    State(st): State<V1State>,
    config: Option<axum::Extension<crate::SupportConfig>>,
    a: Authed,
) -> Result<Response, ApiError> {
    let s = a.session;
    let report = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        Ok(c.transcoding_hardware(&s)?.report)
    })
    .await?;
    let body = json!({
        "product": "swiftly-engine",
        "version": st.info.version,
        "startedAt": st.info.started_at,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "status": st.health.status(),
        "problems": st.health.problems(),
        "metadata": st.health.metadata(),
        "lights": st.health.lights(),
        "hardware": report,
        "config": config.map(|c| c.0.0.clone()),
        "log": crate::logring::last(crate::logring::KEEP),
    });
    let mut res = Json(body).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"swiftly-engine-support.json\""),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_domain::Numbers;

    fn nums() -> Option<Numbers> {
        Some(Numbers {
            season: Some(1),
            episode: Some(4),
            ..Numbers::default()
        })
    }

    #[test]
    fn a_track_shows_artist_and_album_never_season_and_episode() {
        let v = playing_labels(ItemKind::Track, nums(), Some("Mine"), Some("Album"));
        assert_eq!(v, json!({ "artist": "Mine", "album": "Album" }));
        assert!(v.get("season").is_none() && v.get("episode").is_none());
    }

    #[test]
    fn an_episode_shows_season_and_episode_and_a_movie_nothing() {
        assert_eq!(
            playing_labels(ItemKind::Episode, nums(), None, None),
            json!({ "season": 1, "episode": 4 })
        );
        assert_eq!(
            playing_labels(ItemKind::Movie, nums(), None, None),
            json!({})
        );
    }
}
