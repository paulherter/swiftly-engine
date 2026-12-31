//! What a person does: play reports, favourites, playlists, their own record and their app
//! passwords.

use axum::http::HeaderMap;
use engine_core::{
    Core, DataPatch, PlayExtra, PlaylistItem, ProgressKind, ProgressReport, Session,
};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, PlaylistMedia};
use serde_json::{Value, json};

use crate::map;
use crate::params::{Fail, Params};
use crate::{Call, Out, blocking};

pub(crate) async fn scrobble(call: &Call) -> Result<Out, Fail> {
    let ids = call.p.ids("id")?;
    if ids.is_empty() {
        return Err(Fail::new(10, "Required parameter is missing: id"));
    }
    let times: Vec<i64> = call
        .p
        .all("time")
        .iter()
        .filter_map(|t| t.parse::<i64>().ok())
        .collect();
    let submission = call.p.flag("submission", true);
    let s = call.s.clone();
    blocking(&call.core, move |c| {
        for (i, id) in ids.iter().enumerate() {
            let v = c.item(&s, *id)?;
            if v.row.kind != ItemKind::Track {
                return Err(EngineError::NotFound);
            }
            if !submission {
                // "Now playing".
                c.report_progress(
                    &s,
                    ProgressReport {
                        kind: ProgressKind::Start,
                        item: *id,
                        position_ms: Some(0),
                    },
                )?;
            } else if let Some(runtime) = v.row.runtime_ms.filter(|r| *r > 0) {
                // A finished play, counted like any other end of a track. `time` is when it was
                // heard: apps send the plays of an offline day in one go.
                c.report_progress_ex(
                    &s,
                    ProgressReport {
                        kind: ProgressKind::Stop,
                        item: *id,
                        position_ms: Some(runtime),
                    },
                    PlayExtra {
                        heard_at: Some(times.get(i).copied().unwrap_or_else(|| c.now())),
                        ..PlayExtra::default()
                    },
                )?;
            } else {
                c.set_played(&s, *id, true, times.get(i).copied())?;
            }
        }
        Ok(())
    })
    .await?;
    Ok(Out::Data(json!({})))
}

pub(crate) async fn star(call: &Call, on: bool) -> Result<Out, Fail> {
    let mut ids = call.p.ids("id")?;
    ids.extend(call.p.ids("albumId")?);
    ids.extend(call.p.ids("artistId")?);
    if ids.is_empty() {
        return Err(Fail::new(10, "Required parameter is missing: id"));
    }
    let s = call.s.clone();
    blocking(&call.core, move |c| {
        for id in ids {
            let kind = c.item(&s, id)?.row.kind;
            if !matches!(kind, ItemKind::Artist | ItemKind::Album | ItemKind::Track) {
                return Err(EngineError::NotFound);
            }
            c.set_favorite(&s, id, on)?;
        }
        Ok(())
    })
    .await?;
    Ok(Out::Data(json!({})))
}

/// `setRating`: 1 to 5 stars for a song, an album or an artist, 0 takes them away. Kept on the
/// scale every other API reads (0 to 10).
pub(crate) async fn set_rating(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("id")?;
    let stars = match call.p.req("rating")?.parse::<u8>() {
        Ok(n @ 0..=5) => n,
        _ => return Err(Fail::new(10, "rating must be 0 to 5")),
    };
    let s = call.s.clone();
    blocking(&call.core, move |c| {
        let kind = c.item(&s, id)?.row.kind;
        if !matches!(kind, ItemKind::Artist | ItemKind::Album | ItemKind::Track) {
            return Err(EngineError::NotFound);
        }
        let rating = (stars > 0).then(|| f64::from(stars) * 2.0);
        c.patch_user_data(
            &s,
            id,
            DataPatch {
                rating: Some(rating),
                ..DataPatch::default()
            },
        )
        .map(|_| ())
    })
    .await?;
    Ok(Out::Data(json!({})))
}

fn playlist_head(p: &engine_domain::Playlist, owner: &str) -> serde_json::Map<String, Value> {
    let mut o = serde_json::Map::new();
    o.insert("id".into(), json!(p.id.to_string()));
    o.insert("name".into(), json!(p.name));
    o.insert("owner".into(), json!(owner));
    o.insert("public".into(), json!(false));
    o.insert("songCount".into(), json!(p.entry_count));
    o.insert("created".into(), json!(map::iso(p.created_at)));
    o.insert("changed".into(), json!(map::iso(p.updated_at)));
    o
}

/// Every song of a list: the core hands out a page at a time.
fn all_entries(c: &Core, s: &Session, id: Id) -> Result<Vec<PlaylistItem>, EngineError> {
    let mut out: Vec<PlaylistItem> = Vec::new();
    let mut start = 0u32;
    loop {
        let page = c.playlist_items(s, id, start, ItemQuery::MAX_LIMIT)?;
        out.extend(page.items);
        start += ItemQuery::MAX_LIMIT;
        if u64::from(start) >= page.total.unwrap_or(0) {
            return Ok(out);
        }
    }
}

pub(crate) async fn playlists(call: &Call) -> Result<Out, Fail> {
    let s = call.s.clone();
    let list = blocking(&call.core, move |c| {
        let mut out = Vec::new();
        for p in c.playlists(&s)? {
            if p.media != PlaylistMedia::Audio {
                continue;
            }
            let items = all_entries(c, &s, p.id)?;
            let secs: i64 = items
                .iter()
                .map(|i| i.view.row.runtime_ms.unwrap_or(0) / 1000)
                .sum();
            out.push((p, items.len(), secs));
        }
        Ok(out)
    })
    .await?;
    let owner = call.s.user.name.clone();
    let rows: Vec<Value> = list
        .iter()
        .map(|(p, n, secs)| {
            let mut o = playlist_head(p, &owner);
            o.insert("songCount".into(), json!(n));
            o.insert("duration".into(), json!(secs));
            Value::Object(o)
        })
        .collect();
    Ok(Out::Data(json!({"playlists": {"playlist": rows}})))
}

/// One playlist with its songs, as `getPlaylist` answers it.
async fn playlist_with_songs(call: &Call, id: Id) -> Result<Value, Fail> {
    let s = call.s.clone();
    let (p, items) = blocking(&call.core, move |c| {
        let p = c.playlist(&s, id)?;
        let items = all_entries(c, &s, id)?;
        Ok((p, items))
    })
    .await?;
    let mut o = playlist_head(&p, &call.s.user.name);
    let secs: i64 = items
        .iter()
        .map(|i| i.view.row.runtime_ms.unwrap_or(0) / 1000)
        .sum();
    o.insert("songCount".into(), json!(items.len()));
    o.insert("duration".into(), json!(secs));
    o.insert(
        "entry".into(),
        Value::Array(
            items
                .iter()
                .map(|i| Value::Object(map::song(&i.view)))
                .collect(),
        ),
    );
    Ok(Value::Object(o))
}

pub(crate) async fn playlist(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("id")?;
    Ok(Out::Data(
        json!({"playlist": playlist_with_songs(call, id).await?}),
    ))
}

pub(crate) async fn create_playlist(call: &Call) -> Result<Out, Fail> {
    let songs = call.p.ids("songId")?;
    let existing = call
        .p
        .get("playlistId")
        .map(crate::params::parse_id)
        .transpose()?;
    let name = call.p.get("name").map(str::to_owned);
    if existing.is_none() && name.is_none() {
        return Err(Fail::new(10, "Required parameter is missing: name"));
    }
    let s = call.s.clone();
    let id = blocking(&call.core, move |c| match existing {
        // An existing list is rewritten with exactly these songs.
        Some(id) => {
            let all: Vec<Id> = c
                .playlist_item_ids(&s, id)?
                .into_iter()
                .map(|e| e.0)
                .collect();
            // The new songs first: when none of them is to be had the list stays as it was.
            if !songs.is_empty() && c.add_to_playlist(&s, id, &songs, None)?.is_empty() {
                return Err(EngineError::NotFound);
            }
            c.remove_from_playlist(&s, id, &all)?;
            if let Some(n) = name {
                c.rename_playlist(&s, id, &n)?;
            }
            Ok(id)
        }
        None => Ok(c
            .create_playlist(
                &s,
                name.as_deref().unwrap_or_default(),
                Some(PlaylistMedia::Audio),
                &songs,
            )?
            .id),
    })
    .await?;
    Ok(Out::Data(
        json!({"playlist": playlist_with_songs(call, id).await?}),
    ))
}

pub(crate) async fn update_playlist(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("playlistId")?;
    let name = call
        .p
        .get("name")
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    let add = call.p.ids("songIdToAdd")?;
    let remove: Vec<usize> = call
        .p
        .all("songIndexToRemove")
        .iter()
        .filter_map(|i| i.parse().ok())
        .collect();
    let s = call.s.clone();
    blocking(&call.core, move |c| {
        // Looks the list up first: another person's list is "not found".
        c.playlist(&s, id)?;
        if let Some(n) = name {
            c.rename_playlist(&s, id, &n)?;
        }
        if !remove.is_empty() {
            let entries = c.playlist_item_ids(&s, id)?;
            let gone: Vec<Id> = remove
                .iter()
                .filter_map(|i| entries.get(*i).map(|e| e.0))
                .collect();
            c.remove_from_playlist(&s, id, &gone)?;
        }
        if !add.is_empty() {
            c.add_to_playlist(&s, id, &add, None)?;
        }
        Ok(())
    })
    .await?;
    Ok(Out::Data(json!({})))
}

pub(crate) async fn delete_playlist(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("id")?;
    let s = call.s.clone();
    blocking(&call.core, move |c| c.delete_playlist(&s, id)).await?;
    Ok(Out::Data(json!({})))
}

pub(crate) async fn get_user(call: &Call) -> Result<Out, Fail> {
    let me = &call.s.user;
    let asked = call.p.get("username").unwrap_or(&me.name);
    if !asked.eq_ignore_ascii_case(&me.name) && !me.policy.is_administrator {
        return Err(Fail::new(
            50,
            "User is not authorized for the given operation",
        ));
    }
    if !asked.eq_ignore_ascii_case(&me.name) {
        return Err(Fail::not_found());
    }
    let s = call.s.clone();
    let libs = blocking(&call.core, move |c| crate::music_libraries(c, &s)).await?;
    let admin = me.policy.is_administrator;
    Ok(Out::Data(json!({"user": {
        "username": me.name,
        "scrobblingEnabled": true,
        "adminRole": admin,
        "settingsRole": admin,
        "downloadRole": me.policy.enable_content_downloading,
        "uploadRole": false,
        "playlistRole": true,
        "coverArtRole": true,
        "commentRole": false,
        "podcastRole": false,
        "streamRole": true,
        "jukeboxRole": false,
        "shareRole": false,
        "videoConversionRole": false,
        "folder": libs.iter().map(|l| json!(l.id.to_string())).collect::<Vec<_>>(),
    }})))
}

// ---- app passwords (not part of OpenSubsonic: `swiftly*` endpoints) ----

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// Who manages app passwords: a signed-in Swiftly or Jellyfin session (its token in the headers),
/// or the person's own password as `u` and `p`. Never an app password or an `apiKey`: those can not
/// make more of themselves.
pub(crate) fn owner_session(
    core: &Core,
    apps: &crate::AppPasswords,
    headers: &HeaderMap,
    p: &Params,
    ip: &str,
    place: engine_core::Place,
) -> Result<Session, Fail> {
    let local = place.is_local();
    let x_token =
        header(headers, "x-emby-token").or_else(|| header(headers, "x-mediabrowser-token"));
    let client = engine_auth::parse_client_auth(
        header(headers, "authorization"),
        header(headers, "x-emby-authorization"),
        x_token,
        None,
    );
    if let Some(t) = client.token {
        let s = core.authenticate(t.expose(), Some(ip))?;
        core.authorize_request(&s, place)?;
        if s.device.pin_login {
            return Err(Fail::new(
                50,
                "User is not authorized for the given operation",
            ));
        }
        return Ok(s);
    }
    let name = p.req("u")?;
    let pw = crate::auth::decode_password(p.req("p")?);
    let user = core.app_user(name)?;
    core.app_gate(user.as_ref(), name, ip, local)?;
    let ok = crate::auth::own_password(core, apps, user.as_ref(), &pw, || {
        crate::auth::walls_after_the_wait(core, user.as_ref(), name, ip, local)
    })?;
    match (ok, user) {
        (true, Some(u)) => Ok(core.app_accept(u, "swiftly-app-passwords", ip, place)?),
        (_, u) => {
            core.app_reject(u.as_ref(), name, ip, local);
            Err(Fail::new(40, "Wrong username or password"))
        }
    }
}

fn info_json(i: &crate::AppPasswordInfo) -> Value {
    json!({"id": i.id.to_string(), "name": i.name, "created": map::iso(i.created_at)})
}

/// The person the call acts for: the caller, or (administrators) the named `user`.
async fn target(call: &Call) -> Result<Id, Fail> {
    match call.p.get("user").filter(|u| !u.is_empty()) {
        None => Ok(call.s.user.id),
        Some(name) if name.eq_ignore_ascii_case(&call.s.user.name) => Ok(call.s.user.id),
        Some(name) => {
            if !call.s.user.policy.is_administrator {
                return Err(Fail::new(
                    50,
                    "User is not authorized for the given operation",
                ));
            }
            let (core, n) = (call.core.clone(), name.to_owned());
            blocking(&core, move |c| c.app_user(&n))
                .await?
                .map(|u| u.id)
                .ok_or_else(Fail::not_found)
        }
    }
}

pub(crate) async fn create_app_password(call: &Call) -> Result<Out, Fail> {
    let name = call.p.req("name")?.to_owned();
    let user = target(call).await?;
    let apps = call.apps.clone();
    let (info, secret) = blocking(&call.core, move |_| apps.create(user, &name)).await?;
    let mut o = info_json(&info);
    if let Some(m) = o.as_object_mut() {
        // The only time the secret is shown.
        m.insert("secret".into(), json!(secret));
    }
    Ok(Out::Data(json!({"appPassword": o})))
}

pub(crate) async fn list_app_passwords(call: &Call) -> Result<Out, Fail> {
    let user = target(call).await?;
    let apps = call.apps.clone();
    let list = blocking(&call.core, move |_| apps.list(user)).await?;
    Ok(Out::Data(json!({"appPasswords": {
        "appPassword": list.iter().map(info_json).collect::<Vec<_>>()
    }})))
}

pub(crate) async fn delete_app_password(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("id")?;
    let user = target(call).await?;
    let apps = call.apps.clone();
    blocking(&call.core, move |_| apps.delete(user, id)).await?;
    Ok(Out::Data(json!({})))
}
