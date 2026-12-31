//! The play queue (`savePlayQueue`, `getPlayQueue`), `getTopSongs` and the old plain-text
//! `getLyrics`. The queue is the same server queue the Swiftly route keeps
//! (`engine_core::music_queue`), so a person picks it up on another app.

use engine_domain::{EngineError, ItemKind, ItemQuery, SortField, SortOrder};
use serde_json::{Value, json};

use crate::browse::fetch_all;
use crate::map;
use crate::params::Fail;
use crate::{Call, Out, blocking};

/// Of a longer queue the part around the current song is kept: other apps read it back in one answer.
const QUEUE_MAX: usize = 2000;

/// Most songs `getTopSongs` returns when `count` is not given.
const TOP_DEFAULT: usize = 50;

/// `savePlayQueue`: `id` (repeated) in play order, `current` (a song id) and `position` (ms).
/// Without any `id` the queue is emptied. Of a longer queue the part around
/// the current song stays, a few songs before it included. Shuffle and repeat of the saved queue stay as they were.
pub(crate) async fn save(call: &Call) -> Result<Out, Fail> {
    let ids = call.p.ids("id")?;
    let current = match call.p.get("current").filter(|c| !c.is_empty()) {
        Some(c) => Some(crate::params::parse_id(c)?),
        None => None,
    };
    let position = call.p.i64("position")?.unwrap_or(0).max(0);
    let s = call.s.clone();
    blocking(&call.core, move |c| {
        if ids.is_empty() {
            return c.clear_music_queue(&s);
        }
        let mut index = current
            .and_then(|cur| ids.iter().position(|i| *i == cur))
            .unwrap_or(0);
        let mut ids = ids;
        if ids.len() > QUEUE_MAX {
            let from = index.saturating_sub(100).min(ids.len() - QUEUE_MAX);
            ids = ids.split_off(from);
            ids.truncate(QUEUE_MAX);
            index -= from;
        }
        c.edit_music_queue(&s, |q| {
            (q.track_ids, q.index, q.position_ms) = (ids, index, position);
            Ok(())
        })?;
        Ok(())
    })
    .await?;
    Ok(Out::Data(json!({})))
}

/// `getPlayQueue`: the saved queue, or an empty answer when there is none.
pub(crate) async fn get(call: &Call) -> Result<Out, Fail> {
    let s = call.s.clone();
    let (q, songs) = blocking(&call.core, move |c| {
        let q = c.music_queue(&s)?;
        let mut songs = Vec::with_capacity(q.track_ids.len());
        for id in &q.track_ids {
            songs.push(c.item(&s, *id)?);
        }
        Ok((q, songs))
    })
    .await?;
    if songs.is_empty() {
        return Ok(Out::Data(json!({})));
    }
    let current = songs.get(q.index).map(map::id_of);
    let mut o = serde_json::Map::new();
    o.insert(
        "entry".into(),
        Value::Array(songs.iter().map(|v| Value::Object(map::song(v))).collect()),
    );
    if let Some(c) = current {
        o.insert("current".into(), json!(c));
    }
    o.insert("position".into(), json!(q.position_ms));
    o.insert("username".into(), json!(call.s.user.name));
    o.insert("changed".into(), json!(map::iso(q.updated_at)));
    o.insert("changedBy".into(), json!("swiftly"));
    Ok(Out::Data(json!({"playQueue": o})))
}

/// `getTopSongs?artist=<name>&count=`: the artist's songs, most played first (the asking
/// person's own play counts); the engine has no outside charts.
pub(crate) async fn top_songs(call: &Call) -> Result<Out, Fail> {
    let name = call.p.req("artist")?.trim().to_owned();
    let count = call
        .p
        .u32("count")?
        .map_or(TOP_DEFAULT, |n| n as usize)
        .clamp(1, 500);
    let s = call.s.clone();
    let songs = blocking(&call.core, move |c| {
        let q = ItemQuery {
            kinds: vec![ItemKind::Artist],
            search: Some(name.clone()),
            ..ItemQuery::default()
        };
        let artist = fetch_all(c, &s, &q, false, 200)?
            .into_iter()
            .find(|a| a.row.title.eq_ignore_ascii_case(&name));
        let Some(artist) = artist else {
            return Ok(Vec::new());
        };
        let q = ItemQuery {
            parent: Some(artist.row.id),
            kinds: vec![ItemKind::Track],
            recursive: true,
            sort: vec![
                (SortField::PlayCount, SortOrder::Descending),
                (SortField::SortName, SortOrder::Ascending),
            ],
            ..ItemQuery::default()
        };
        fetch_all(c, &s, &q, true, count)
    })
    .await?;
    let list: Vec<Value> = songs
        .iter()
        .take(count)
        .map(|v| Value::Object(map::song(v)))
        .collect();
    Ok(Out::Data(if list.is_empty() {
        json!({"topSongs": {}})
    } else {
        json!({"topSongs": {"song": list}})
    }))
}

/// `getLyrics?artist=&title=`: the old plain-text call (Symfonium falls back to it). The best
/// title match among the person's songs, preferring the one of that artist.
pub(crate) async fn plain_lyrics(call: &Call) -> Result<Out, Fail> {
    let title = call.p.req("title")?.trim().to_owned();
    let artist = call.p.get("artist").unwrap_or("").trim().to_owned();
    let s = call.s.clone();
    let found = blocking(&call.core, move |c| {
        let q = ItemQuery {
            kinds: vec![ItemKind::Track],
            recursive: true,
            search: Some(title.clone()),
            ..ItemQuery::default()
        };
        let hits: Vec<_> = fetch_all(c, &s, &q, false, 200)?
            .into_iter()
            .filter(|v| v.row.title.eq_ignore_ascii_case(&title))
            .collect();
        let pick = hits
            .iter()
            .find(|v| {
                v.music
                    .as_ref()
                    .and_then(|m| m.track_artist.as_ref().or(m.artist.as_ref().map(|a| &a.1)))
                    .is_some_and(|a| a.eq_ignore_ascii_case(&artist))
            })
            .or(hits.first());
        let Some(v) = pick else { return Ok(None) };
        let who = v
            .music
            .as_ref()
            .and_then(|m| {
                m.track_artist
                    .clone()
                    .or(m.artist.as_ref().map(|a| a.1.clone()))
            })
            .unwrap_or_default();
        match c.lyrics(&s, v.row.id) {
            Ok(Some(l)) => Ok(Some((
                who,
                v.row.title.clone(),
                l.lines
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ))),
            Ok(None) | Err(EngineError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    })
    .await?;
    Ok(Out::Data(match found {
        Some((artist, title, value)) => {
            json!({"lyrics": {"artist": artist, "title": title, "value": value}})
        }
        None => json!({"lyrics": {}}),
    }))
}
