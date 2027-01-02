//! Browsing: folders, indexes, artists, albums, one song.

use engine_core::{Core, ItemView, Session};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, SortField, SortOrder};
use serde_json::{Value, json};

use crate::map;
use crate::params::Fail;
use crate::{Call, Out, blocking, music_libraries};

/// Articles the index ignores (shown to the app; the sort name already leaves them out).
const IGNORED_ARTICLES: &str = "The El La Los Las Le Les";

/// Every item of a query, page after page. Stops at `cap` items.
pub(crate) fn fetch_all(
    c: &Core,
    s: &Session,
    q: &ItemQuery,
    with_sources: bool,
    cap: usize,
) -> Result<Vec<ItemView>, EngineError> {
    let mut out: Vec<ItemView> = Vec::new();
    loop {
        let mut page_q = q.clone();
        page_q.start = u32::try_from(out.len()).unwrap_or(u32::MAX);
        page_q.limit = ItemQuery::MAX_LIMIT;
        let page = c.items_ex(s, page_q, with_sources)?;
        let n = page.items.len();
        out.extend(page.items);
        let done = page.total.is_some_and(|t| out.len() as u64 >= t);
        if n == 0 || done || n < ItemQuery::MAX_LIMIT as usize || out.len() >= cap {
            break;
        }
    }
    out.truncate(cap);
    Ok(out)
}

/// The library a call is narrowed to: `musicFolderId`, or `None` for all of the person's music.
pub(crate) fn folder(call: &Call) -> Result<Option<Id>, Fail> {
    match call.p.get("musicFolderId").filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => Ok(Some(crate::params::parse_id(v)?)),
    }
}

pub(crate) async fn music_folders(call: &Call) -> Result<Out, Fail> {
    let s = call.s.clone();
    let libs = blocking(&call.core, move |c| music_libraries(c, &s)).await?;
    let list: Vec<Value> = libs
        .iter()
        .map(|l| json!({"id": l.id.to_string(), "name": l.name}))
        .collect();
    Ok(Out::Data(json!({"musicFolders": {"musicFolder": list}})))
}

fn letter(name: &str) -> String {
    match name.chars().find(|c| !c.is_whitespace()) {
        Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
        _ => "#".to_owned(),
    }
}

/// Artists grouped by first letter, A to Z, `#` last.
async fn grouped(call: &Call) -> Result<Vec<Value>, Fail> {
    let (s, lib) = (call.s.clone(), folder(call)?);
    let views = blocking(&call.core, move |c| {
        let q = ItemQuery {
            library: lib,
            kinds: vec![ItemKind::Artist],
            recursive: true,
            sort: vec![(SortField::SortName, SortOrder::Ascending)],
            ..ItemQuery::default()
        };
        fetch_all(c, &s, &q, false, 100_000)
    })
    .await?;
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for v in &views {
        let l = letter(if v.row.sort_title.is_empty() {
            &v.row.title
        } else {
            &v.row.sort_title
        });
        let one = Value::Object(map::artist(v));
        match groups.iter_mut().find(|(g, _)| *g == l) {
            Some((_, list)) => list.push(one),
            None => groups.push((l, vec![one])),
        }
    }
    groups.sort_by(|a, b| (a.0 == "#", &a.0).cmp(&(b.0 == "#", &b.0)));
    Ok(groups
        .into_iter()
        .map(|(name, artist)| json!({"name": name, "artist": artist}))
        .collect())
}

pub(crate) async fn artists(call: &Call) -> Result<Out, Fail> {
    let index = grouped(call).await?;
    Ok(Out::Data(
        json!({"artists": {"ignoredArticles": IGNORED_ARTICLES, "index": index}}),
    ))
}

pub(crate) async fn indexes(call: &Call) -> Result<Out, Fail> {
    let index = grouped(call).await?;
    let now = call.core.now();
    Ok(Out::Data(json!({"indexes": {
        "ignoredArticles": IGNORED_ARTICLES,
        "lastModified": now,
        "index": index,
    }})))
}

/// The albums of an artist, oldest first.
fn albums_of(c: &Core, s: &Session, artist: Id) -> Result<Vec<ItemView>, EngineError> {
    let q = ItemQuery {
        parent: Some(artist),
        kinds: vec![ItemKind::Album],
        ..ItemQuery::default()
    };
    let mut v = fetch_all(c, s, &q, false, 10_000)?;
    oldest_first(&mut v);
    Ok(v)
}

fn oldest_first(albums: &mut [ItemView]) {
    albums.sort_by(|a, b| {
        (a.row.year.unwrap_or(i32::MAX), &a.row.sort_title)
            .cmp(&(b.row.year.unwrap_or(i32::MAX), &b.row.sort_title))
    });
}

/// The songs of an album in disc and track order.
pub(crate) fn songs_of(c: &Core, s: &Session, album: Id) -> Result<Vec<ItemView>, EngineError> {
    let q = ItemQuery {
        parent: Some(album),
        kinds: vec![ItemKind::Track],
        ..ItemQuery::default()
    };
    fetch_all(c, s, &q, true, 10_000)
}

fn visible_kind(c: &Core, s: &Session, id: Id, kind: ItemKind) -> Result<ItemView, EngineError> {
    let v = c.item(s, id)?;
    if v.row.kind == kind {
        Ok(v)
    } else {
        Err(EngineError::NotFound)
    }
}

/// The scheme and host the caller used, for links that must work outside this request.
pub(crate) fn origin(parts: &axum::http::request::Parts) -> Option<String> {
    let host = parts
        .headers
        .get(axum::http::header::HOST)?
        .to_str()
        .ok()
        .filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_graphic()))?;
    let own = parts.extensions.get::<engine_auth::OverTls>().is_some();
    let scheme = match parts
        .headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
    {
        Some("https") => "https",
        _ if own => "https",
        _ => "http",
    };
    Some(format!("{scheme}://{host}"))
}

/// The item whose picture stands for an artist: its own, else the first album with a cover.
pub(crate) fn artist_picture(
    c: &Core,
    s: &Session,
    v: &ItemView,
) -> Result<Option<Id>, EngineError> {
    if map::cover_id(v).is_some() {
        return Ok(Some(v.row.id));
    }
    Ok(albums_of(c, s, v.row.id)?
        .iter()
        .find(|a| map::cover_id(a).is_some())
        .map(|a| a.row.id))
}

/// A link to a picture through the public image route (no login in it; it works while the server
/// allows anonymous images, the default, like Jellyfin item images).
pub(crate) fn image_link(origin: &str, id: Id, side: u32) -> String {
    format!("{origin}/Items/{id}/Images/Primary?maxWidth={side}&maxHeight={side}")
}

/// Whose page an artist id opens.
pub(crate) enum Who {
    /// An album artist.
    Artist(Box<ItemView>),
    /// Somebody who is only named on songs (a guest, a song of a sampler), with the albums those
    /// songs are on, oldest first.
    Guest { name: String, albums: Vec<ItemView> },
}

/// The artist behind `id`: an album artist, or a person named on songs (`map::song` gives them an
/// id of their own). One who has albums under the same name too is that album artist.
pub(crate) fn who(c: &Core, s: &Session, id: Id) -> Result<Who, EngineError> {
    match visible_kind(c, s, id, ItemKind::Artist) {
        Ok(v) => return Ok(Who::Artist(Box::new(v))),
        Err(EngineError::NotFound) => {}
        Err(e) => return Err(e),
    }
    let name = engine_api_jellyfin::performing_name(c, s, id)?;
    if let Some(v) = c.real_artist_named(s, &name)? {
        return Ok(Who::Artist(Box::new(v)));
    }
    let mut ids: Vec<Id> = Vec::new();
    for t in engine_api_jellyfin::performing_tracks(c, s, id)? {
        if let Some((a, _)) = t.music.as_ref().and_then(|m| m.album.as_ref())
            && !ids.contains(a)
        {
            ids.push(*a);
        }
    }
    let mut albums = Vec::new();
    for chunk in ids.chunks(200) {
        let q = ItemQuery {
            ids: chunk.to_vec(),
            kinds: vec![ItemKind::Album],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        albums.extend(c.items_ex(s, q, false)?.items);
    }
    oldest_first(&mut albums);
    Ok(Who::Guest { name, albums })
}

/// A guest as `ArtistID3`, with the cover of an album they are on.
fn guest_artist(id: Id, name: &str, albums: &[ItemView]) -> map::Obj {
    let mut o = map::Obj::new();
    o.insert("id".into(), json!(id.to_string()));
    o.insert("name".into(), json!(name));
    o.insert("sortName".into(), json!(name.to_lowercase()));
    if let Some(cover) = albums.iter().find_map(map::cover_id) {
        o.insert("coverArt".into(), json!(cover));
    }
    o
}

pub(crate) async fn artist(call: &Call) -> Result<Out, Fail> {
    let (s, id) = (call.s.clone(), call.p.id("id")?);
    let (mut o, albums, pic) = blocking(&call.core, move |c| match who(c, &s, id)? {
        Who::Artist(v) => {
            let albums = albums_of(c, &s, v.row.id)?;
            let pic = artist_picture(c, &s, &v)?;
            Ok((map::artist(&v), albums, pic))
        }
        Who::Guest { name, albums } => {
            let pic = albums.iter().find(|a| map::cover_id(a).is_some());
            let pic = pic.map(|a| a.row.id);
            Ok((guest_artist(id, &name, &albums), albums, pic))
        }
    })
    .await?;
    if let (Some(pic), Some(origin)) = (pic, origin(&call.parts)) {
        o.insert(
            "artistImageUrl".into(),
            json!(image_link(&origin, pic, 600)),
        );
    }
    o.insert("albumCount".into(), json!(albums.len()));
    o.insert(
        "album".into(),
        Value::Array(
            albums
                .iter()
                .map(|a| Value::Object(map::album(a, None)))
                .collect(),
        ),
    );
    Ok(Out::Data(json!({"artist": o})))
}

/// `getArtistInfo` and `getArtistInfo2`: the picture links; nothing else is known.
pub(crate) async fn artist_info(call: &Call, v2: bool) -> Result<Out, Fail> {
    let (s, id) = (call.s.clone(), call.p.id("id")?);
    let pic = blocking(&call.core, move |c| match who(c, &s, id)? {
        Who::Artist(v) => artist_picture(c, &s, &v),
        Who::Guest { albums, .. } => Ok(albums
            .iter()
            .find(|a| map::cover_id(a).is_some())
            .map(|a| a.row.id)),
    })
    .await?;
    let mut o = serde_json::Map::new();
    if let (Some(pic), Some(origin)) = (pic, origin(&call.parts)) {
        o.insert("smallImageUrl".into(), json!(image_link(&origin, pic, 64)));
        o.insert(
            "mediumImageUrl".into(),
            json!(image_link(&origin, pic, 300)),
        );
        o.insert("largeImageUrl".into(), json!(image_link(&origin, pic, 600)));
    }
    let key = if v2 { "artistInfo2" } else { "artistInfo" };
    Ok(Out::Data(json!({ key: o })))
}

pub(crate) async fn album(call: &Call) -> Result<Out, Fail> {
    let (s, id) = (call.s.clone(), call.p.id("id")?);
    let (v, songs) = blocking(&call.core, move |c| {
        let v = visible_kind(c, &s, id, ItemKind::Album)?;
        let songs = songs_of(c, &s, id)?;
        Ok((v, songs))
    })
    .await?;
    let secs: i64 = songs
        .iter()
        .map(|s| s.row.runtime_ms.unwrap_or(0) / 1000)
        .sum();
    let mut o = map::album(
        &v,
        Some((u32::try_from(songs.len()).unwrap_or(u32::MAX), secs)),
    );
    o.insert(
        "song".into(),
        Value::Array(songs.iter().map(|s| Value::Object(map::song(s))).collect()),
    );
    Ok(Out::Data(json!({"album": o})))
}

pub(crate) async fn song(call: &Call) -> Result<Out, Fail> {
    let (s, id) = (call.s.clone(), call.p.id("id")?);
    let v = blocking(&call.core, move |c| {
        visible_kind(c, &s, id, ItemKind::Track)
    })
    .await?;
    Ok(Out::Data(json!({"song": map::song(&v)})))
}

pub(crate) async fn music_directory(call: &Call) -> Result<Out, Fail> {
    let (s, id) = (call.s.clone(), call.p.id("id")?);
    let found = blocking(&call.core, move |c| {
        let v = match c.item(&s, id) {
            Ok(v) => v,
            // The folder of a guest, or of the album artist of the same name.
            Err(EngineError::NotFound) => match who(c, &s, id)? {
                Who::Artist(v) => *v,
                Who::Guest { name, albums } => return Ok(Err((name, albums))),
            },
            Err(e) => return Err(e),
        };
        let kids = match v.row.kind {
            ItemKind::Artist => albums_of(c, &s, v.row.id)?,
            ItemKind::Album => songs_of(c, &s, id)?,
            _ => return Err(EngineError::NotFound),
        };
        Ok(Ok((v, kids)))
    })
    .await?;
    let (v, kids) = match found {
        Ok(x) => x,
        Err((name, albums)) => {
            let child: Vec<Value> = albums
                .iter()
                .map(|a| Value::Object(map::album_dir(a)))
                .collect();
            return Ok(Out::Data(json!({"directory":
                {"id": id.to_string(), "name": name, "child": child}})));
        }
    };
    let child: Vec<Value> = kids
        .iter()
        .map(|k| {
            Value::Object(if k.row.kind == ItemKind::Album {
                map::album_dir(k)
            } else {
                map::song(k)
            })
        })
        .collect();
    let mut dir = json!({"id": map::id_of(&v), "name": v.row.title, "child": child});
    if let (Some(o), Some((pid, _))) = (
        dir.as_object_mut(),
        v.music.as_ref().and_then(|m| m.artist.as_ref()),
    ) {
        o.insert("parent".into(), json!(pid.to_string()));
    }
    if let Some(o) = dir.as_object_mut()
        && v.data.as_ref().is_some_and(|d| d.is_favorite)
        && let Some(d) = &v.data
    {
        o.insert(
            "starred".into(),
            json!(map::iso(d.favorited_at.unwrap_or(d.updated_at))),
        );
    }
    Ok(Out::Data(json!({"directory": dir})))
}

/// `getScanStatus`: whether a scan runs, the songs and albums the person may see, and the end of
/// the last scan. Feishin asks until `scanning` is false and reads every field.
pub(crate) async fn scan_status(call: &Call) -> Result<Out, Fail> {
    let scanning = call.scan.running();
    let s = call.s.clone();
    let (songs, albums, last) = blocking(&call.core, move |c| {
        let last = crate::music_libraries(c, &s)?
            .iter()
            .filter_map(|l| l.last_scan_at)
            .max();
        Ok((
            c.count_kind(&s, ItemKind::Track)?,
            c.count_kind(&s, ItemKind::Album)?,
            last,
        ))
    })
    .await?;
    let mut o = serde_json::Map::new();
    o.insert("scanning".into(), json!(scanning));
    o.insert("count".into(), json!(songs));
    // An album is a folder here, as in `getMusicDirectory`.
    o.insert("folderCount".into(), json!(albums));
    if let Some(t) = last {
        o.insert("lastScan".into(), json!(map::iso(t)));
    }
    Ok(Out::Data(json!({ "scanStatus": o })))
}

/// `startScan`: searches the music folders now (administrators), and answers like
/// `getScanStatus`. `fullScan` changes nothing: every scan looks at every folder.
pub(crate) async fn start_scan(call: &Call) -> Result<Out, Fail> {
    if !call.s.is_admin() {
        return Err(Fail::new(50, "Only an administrator may start a scan"));
    }
    let s = call.s.clone();
    let libs = blocking(&call.core, move |c| crate::music_libraries(c, &s)).await?;
    if !call.scan.running() {
        call.scan.start(libs.iter().map(|l| l.id).collect());
    }
    scan_status(call).await
}
