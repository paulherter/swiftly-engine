//! Lists: albums by type, random songs, songs of a genre, search, favourites.

use std::collections::HashSet;

use engine_core::{Core, ItemView, Session};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, SortField, SortOrder};
use serde_json::{Value, json};

use crate::browse::{fetch_all, folder};
use crate::map;
use crate::params::Fail;
use crate::{Call, Out, blocking};

/// Most items one list call returns.
const MAX_SIZE: u32 = 500;
/// Most items of one kind `search3` returns: the API names no most, and apps that load a whole
/// library with an empty search take a short answer for its end.
const SEARCH_MAX: u32 = 10_000;
/// Most items a list that has to be sorted here reads.
const SORT_CAP: usize = 50_000;

fn shuffle<T>(v: &mut [T], mut seed: u64) {
    seed |= 1;
    for i in (1..v.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

fn seed_of(c: &Core, salt: u64) -> u64 {
    u64::try_from(c.now())
        .unwrap_or(1)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ salt
}

fn albums_query(lib: Option<Id>) -> ItemQuery {
    ItemQuery {
        library: lib,
        kinds: vec![ItemKind::Album],
        recursive: true,
        ..ItemQuery::default()
    }
}

fn tracks_query(lib: Option<Id>) -> ItemQuery {
    ItemQuery {
        library: lib,
        kinds: vec![ItemKind::Track],
        recursive: true,
        ..ItemQuery::default()
    }
}

/// The years between `a` and `b`, both ends included, newest first when `a` is the later one.
/// Apps leave an end open with 0 or 3000: only years music can have are named.
fn years_between(a: i32, b: i32) -> Vec<i32> {
    let mut years: Vec<i32> = (a.min(b).max(1700)..=a.max(b).min(2099)).collect();
    if years.is_empty() {
        // Nothing matches, instead of no filter at all.
        years.push(a);
    }
    if a > b {
        years.reverse();
    }
    years
}

/// A stretch of a list: as many items as asked, however many pages of the core that takes.
fn fetch_range(
    c: &Core,
    s: &Session,
    q: &ItemQuery,
    with_sources: bool,
    count: u32,
) -> Result<Vec<ItemView>, EngineError> {
    let mut out: Vec<ItemView> = Vec::new();
    while (out.len() as u32) < count {
        let mut page = q.clone();
        page.start = q.start.saturating_add(out.len() as u32);
        page.limit = (count - out.len() as u32).min(ItemQuery::MAX_LIMIT);
        let want = page.limit as usize;
        let got = c.items_ex(s, page, with_sources)?.items;
        let n = got.len();
        out.extend(got);
        if n < want {
            break;
        }
    }
    Ok(out)
}

/// Albums in the order their tracks were played or counted: the album of the first track, then of
/// the next track that is not yet listed.
fn albums_by_tracks(
    c: &Core,
    s: &Session,
    lib: Option<Id>,
    sort: SortField,
) -> Result<Vec<ItemView>, EngineError> {
    let mut q = tracks_query(lib);
    q.is_played = Some(true);
    q.sort = vec![(sort, SortOrder::Descending)];
    let tracks = fetch_all(c, s, &q, false, 5_000)?;
    let mut seen = HashSet::new();
    let order: Vec<Id> = tracks
        .iter()
        .filter_map(|t| t.music.as_ref()?.album.as_ref().map(|a| a.0))
        .filter(|id| seen.insert(*id))
        .collect();
    let mut found = Vec::new();
    for chunk in order.chunks(200) {
        let q = ItemQuery {
            ids: chunk.to_vec(),
            kinds: vec![ItemKind::Album],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        found.extend(c.items_ex(s, q, false)?.items);
    }
    let pos = |id: &Id| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
    found.sort_by_key(|v| pos(&v.row.id));
    Ok(found)
}

/// The albums of one list type, already cut to `offset` and `size`.
fn pick_albums(
    c: &Core,
    s: &Session,
    kind: &str,
    lib: Option<Id>,
    (from, to, genre): (Option<i32>, Option<i32>, Option<String>),
    (offset, size): (u32, u32),
) -> Result<Vec<ItemView>, EngineError> {
    let page = |mut q: ItemQuery| -> Result<Vec<ItemView>, EngineError> {
        q.start = offset;
        q.limit = size;
        Ok(c.items_ex(s, q, false)?.items)
    };
    let cut = |v: Vec<ItemView>| -> Vec<ItemView> {
        v.into_iter()
            .skip(offset as usize)
            .take(size as usize)
            .collect()
    };
    let mut q = albums_query(lib);
    match kind {
        "newest" => {
            q.sort = vec![(SortField::DateCreated, SortOrder::Descending)];
            page(q)
        }
        "alphabeticalByName" => {
            q.sort = vec![(SortField::SortName, SortOrder::Ascending)];
            page(q)
        }
        "highest" => {
            // The person's own stars; albums without any follow by name.
            q.sort = vec![(SortField::SortName, SortOrder::Ascending)];
            let mut all = fetch_all(c, s, &q, false, SORT_CAP)?;
            all.sort_by_key(|v| std::cmp::Reverse(map::stars(v)));
            Ok(cut(all))
        }
        "starred" => {
            q.is_favorite = Some(true);
            page(q)
        }
        "byYear" => {
            let (a, b) = (from.unwrap_or(0), to.unwrap_or(9999));
            q.years = years_between(a, b);
            // An album has a year, hardly ever a day.
            let order = if a > b {
                SortOrder::Descending
            } else {
                SortOrder::Ascending
            };
            q.sort = vec![
                (SortField::Year, order),
                (SortField::SortName, SortOrder::Ascending),
            ];
            page(q)
        }
        "byGenre" => {
            q.genres = vec![genre.unwrap_or_default()];
            page(q)
        }
        "random" => {
            let mut all = fetch_all(c, s, &q, false, SORT_CAP)?;
            shuffle(&mut all, seed_of(c, offset.into()));
            Ok(cut(all))
        }
        "alphabeticalByArtist" => {
            let mut all = fetch_all(c, s, &q, false, SORT_CAP)?;
            let artist = |v: &ItemView| {
                v.music
                    .as_ref()
                    .and_then(|m| m.artist.as_ref())
                    .map(|a| a.1.to_lowercase())
                    .unwrap_or_default()
            };
            all.sort_by(|a, b| (artist(a), &a.row.sort_title).cmp(&(artist(b), &b.row.sort_title)));
            Ok(cut(all))
        }
        "frequent" => Ok(cut(albums_by_tracks(c, s, lib, SortField::PlayCount)?)),
        "recent" => Ok(cut(albums_by_tracks(c, s, lib, SortField::DatePlayed)?)),
        _ => Err(EngineError::invalid("type", "unknown list type")),
    }
}

pub(crate) async fn album_list(call: &Call, id3: bool) -> Result<Out, Fail> {
    let kind = call.p.req("type")?.to_owned();
    let size = call.p.u32("size")?.unwrap_or(10).min(MAX_SIZE);
    let offset = call.p.u32("offset")?.unwrap_or(0);
    let lib = folder(call)?;
    let from = call.p.i64("fromYear")?.map(|y| y as i32);
    let to = call.p.i64("toYear")?.map(|y| y as i32);
    let genre = call.p.get("genre").map(str::to_owned);
    if kind == "byGenre" && genre.is_none() {
        return Err(Fail::new(10, "Required parameter is missing: genre"));
    }
    let s = call.s.clone();
    let albums = blocking(&call.core, move |c| {
        pick_albums(c, &s, &kind, lib, (from, to, genre), (offset, size))
    })
    .await?;
    let list: Vec<Value> = albums
        .iter()
        .map(|a| {
            Value::Object(if id3 {
                crate::map::album(a, None)
            } else {
                map::album_dir(a)
            })
        })
        .collect();
    let key = if id3 { "albumList2" } else { "albumList" };
    Ok(Out::Data(json!({ key: {"album": list} })))
}

pub(crate) async fn random_songs(call: &Call) -> Result<Out, Fail> {
    let size = call.p.u32("size")?.unwrap_or(10).min(MAX_SIZE) as usize;
    let lib = folder(call)?;
    let from = call.p.i64("fromYear")?;
    let to = call.p.i64("toYear")?;
    let genre = call
        .p
        .get("genre")
        .filter(|g| !g.is_empty())
        .map(str::to_owned);
    let s = call.s.clone();
    let songs = blocking(&call.core, move |c| {
        let mut q = tracks_query(lib);
        if let Some(g) = genre {
            q.genres = vec![g];
        }
        if from.is_some() || to.is_some() {
            let (a, b) = (from.unwrap_or(0) as i32, to.unwrap_or(9999) as i32);
            q.years = years_between(a.min(b), a.max(b));
        }
        let mut probe = q.clone();
        probe.limit = 1;
        let total = c.items_ex(&s, probe, false)?.total.unwrap_or(0) as usize;
        let seed = seed_of(c, size as u64);
        if total <= 2_000 {
            let mut all = fetch_all(c, &s, &q, true, 2_000)?;
            shuffle(&mut all, seed);
            all.truncate(size);
            return Ok(all);
        }
        // A big library: random places, one song each.
        let mut places: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        let mut i = 0u64;
        while places.len() < size.min(total) {
            // splitmix64: as many different places as songs were asked for.
            i += 1;
            let mut z = seed.wrapping_add(i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            places.insert(((z ^ (z >> 31)) % total as u64) as usize);
        }
        let mut out = Vec::new();
        for at in places {
            let mut one = q.clone();
            one.start = at as u32;
            one.limit = 1;
            out.extend(c.items_ex(&s, one, true)?.items);
        }
        shuffle(&mut out, seed);
        Ok(out)
    })
    .await?;
    let list: Vec<Value> = songs.iter().map(|v| Value::Object(map::song(v))).collect();
    Ok(Out::Data(json!({"randomSongs": {"song": list}})))
}

/// `getSimilarSongs(2)`: `count` songs like the song, album or artist `id`, in the order of the
/// Jellyfin InstantMix and `/music/radio` (one ranking in the core). A song seed is left out.
pub(crate) async fn similar_songs(call: &Call, key: &'static str) -> Result<Out, Fail> {
    let seed = call.p.id("id")?;
    let count = call.p.u32("count")?.unwrap_or(50).clamp(1, MAX_SIZE) as usize;
    let s = call.s.clone();
    let songs = blocking(&call.core, move |c| {
        let ids = match c.item(&s, seed) {
            // Somebody who is only named on songs: songs like those.
            Err(EngineError::NotFound) => {
                let own: Vec<Id> = engine_api_jellyfin::performing_tracks(c, &s, seed)?
                    .iter()
                    .map(|v| v.row.id)
                    .collect();
                c.music_radio_tracks(&s, &own, &[], count, 0)?
            }
            _ => c.music_radio(&s, Some(seed), None, &[], count + 1, 0)?,
        };
        let mut found = std::collections::HashMap::new();
        for chunk in ids.chunks(200) {
            let q = ItemQuery {
                ids: chunk.to_vec(),
                kinds: vec![ItemKind::Track],
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            };
            found.extend(
                c.items_ex(&s, q, true)?
                    .items
                    .into_iter()
                    .map(|v| (v.row.id, v)),
            );
        }
        Ok(ids
            .iter()
            .filter(|i| **i != seed)
            .filter_map(|i| found.remove(i))
            .take(count)
            .collect::<Vec<_>>())
    })
    .await?;
    let list: Vec<Value> = songs.iter().map(|v| Value::Object(map::song(v))).collect();
    Ok(Out::Data(json!({ key: {"song": list} })))
}

pub(crate) async fn songs_by_genre(call: &Call) -> Result<Out, Fail> {
    let genre = call.p.req("genre")?.to_owned();
    let count = call.p.u32("count")?.unwrap_or(10).min(MAX_SIZE);
    let offset = call.p.u32("offset")?.unwrap_or(0);
    let lib = folder(call)?;
    let s = call.s.clone();
    let songs = blocking(&call.core, move |c| {
        let mut q = tracks_query(lib);
        q.genres = vec![genre];
        q.start = offset;
        q.limit = count;
        Ok(c.items_ex(&s, q, true)?.items)
    })
    .await?;
    let list: Vec<Value> = songs.iter().map(|v| Value::Object(map::song(v))).collect();
    Ok(Out::Data(json!({"songsByGenre": {"song": list}})))
}

pub(crate) async fn search(call: &Call, key: &'static str) -> Result<Out, Fail> {
    let text = call
        .p
        .get("query")
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .trim()
        .chars()
        .take(200)
        .collect::<String>();
    let counts = [
        (
            "artist",
            call.p.u32("artistCount")?.unwrap_or(20),
            call.p.u32("artistOffset")?.unwrap_or(0),
        ),
        (
            "album",
            call.p.u32("albumCount")?.unwrap_or(20),
            call.p.u32("albumOffset")?.unwrap_or(0),
        ),
        (
            "song",
            call.p.u32("songCount")?.unwrap_or(20),
            call.p.u32("songOffset")?.unwrap_or(0),
        ),
    ];
    let lib = folder(call)?;
    let s = call.s.clone();
    let found = blocking(&call.core, move |c| {
        let mut out: Vec<Vec<ItemView>> = Vec::new();
        for (kind, count, offset) in counts {
            if count == 0 {
                out.push(Vec::new());
                continue;
            }
            let kinds = match kind {
                "artist" => ItemKind::Artist,
                "album" => ItemKind::Album,
                _ => ItemKind::Track,
            };
            let q = ItemQuery {
                library: lib,
                kinds: vec![kinds],
                recursive: true,
                start: offset,
                ..ItemQuery::default()
            };
            let count = count.min(SEARCH_MAX);
            let songs = kind == "song";
            out.push(if text.is_empty() {
                fetch_range(c, &s, &q, songs, count)?
            } else {
                let q = ItemQuery {
                    limit: count,
                    skip_total: true,
                    ..q
                };
                c.search_items(&s, q, &text, true, songs)?.items
            });
        }
        Ok(out)
    })
    .await?;
    let mut o = serde_json::Map::new();
    let (artists, albums, songs) = (&found[0], &found[1], &found[2]);
    o.insert(
        "artist".into(),
        Value::Array(
            artists
                .iter()
                .map(|v| Value::Object(map::artist(v)))
                .collect(),
        ),
    );
    o.insert(
        "album".into(),
        Value::Array(
            albums
                .iter()
                .map(|v| Value::Object(map::album(v, None)))
                .collect(),
        ),
    );
    o.insert(
        "song".into(),
        Value::Array(songs.iter().map(|v| Value::Object(map::song(v))).collect()),
    );
    Ok(Out::Data(json!({ key: o })))
}

pub(crate) async fn starred(call: &Call, key: &'static str) -> Result<Out, Fail> {
    let lib = folder(call)?;
    let id3 = key == "starred2";
    let s = call.s.clone();
    let found = blocking(&call.core, move |c| {
        let mut out: Vec<Vec<ItemView>> = Vec::new();
        for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
            let q = ItemQuery {
                library: lib,
                kinds: vec![kind],
                recursive: true,
                is_favorite: Some(true),
                // Newest favourite first (getStarred/getStarred2).
                sort: vec![(SortField::DateFavorited, SortOrder::Descending)],
                ..ItemQuery::default()
            };
            out.push(fetch_all(c, &s, &q, kind == ItemKind::Track, 10_000)?);
        }
        Ok(out)
    })
    .await?;
    let artists: Vec<Value> = found[0]
        .iter()
        .map(|v| {
            Value::Object(if id3 {
                map::artist(v)
            } else {
                map::artist_dir(v)
            })
        })
        .collect();
    let albums: Vec<Value> = found[1]
        .iter()
        .map(|v| {
            Value::Object(if id3 {
                map::album(v, None)
            } else {
                map::album_dir(v)
            })
        })
        .collect();
    let songs: Vec<Value> = found[2]
        .iter()
        .map(|v| Value::Object(map::song(v)))
        .collect();
    Ok(Out::Data(
        json!({ key: {"artist": artists, "album": albums, "song": songs} }),
    ))
}

/// `getGenres`: every genre of the person's visible music with its song and album counts, from
/// the same visible-items queries as the lists (library, age limit and tags apply).
pub(crate) async fn genres(call: &Call) -> Result<Out, Fail> {
    let (s, lib) = (call.s.clone(), folder(call)?);
    let rows = blocking(&call.core, move |c| {
        if let Some(all) = c.music_genre_counts(&s, tracks_query(lib))? {
            return Ok(all
                .into_iter()
                .map(|(g, songs, albums)| {
                    json!({"value": g, "songCount": songs, "albumCount": albums})
                })
                .collect());
        }
        // A store that cannot count them in one read.
        let mut names_q = tracks_query(lib);
        names_q.limit = 10_000;
        let names = c.genres(&s, names_q)?.items;
        let count = |mut q: ItemQuery, g: &str| -> Result<u64, EngineError> {
            q.genres = vec![g.to_owned()];
            q.limit = 1;
            Ok(c.items_ex(&s, q, false)?.total.unwrap_or(0))
        };
        let mut rows = Vec::new();
        for g in names {
            let songs = count(tracks_query(lib), &g)?;
            let albums = count(albums_query(lib), &g)?;
            if songs > 0 || albums > 0 {
                rows.push(json!({"value": g, "songCount": songs, "albumCount": albums}));
            }
        }
        Ok(rows)
    })
    .await?;
    Ok(Out::Data(json!({"genres": {"genre": rows}})))
}

#[cfg(test)]
mod tests {
    use super::years_between;

    #[test]
    fn open_ends_name_every_year_music_can_have() {
        assert_eq!(years_between(1990, 1992), vec![1990, 1991, 1992]);
        assert_eq!(years_between(1992, 1990), vec![1992, 1991, 1990]);
        for (a, b) in [(0, 3000), (3000, 0), (0, 9999)] {
            let y = years_between(a, b);
            assert!(y.len() == 400 && y.contains(&1965) && y.contains(&2026));
        }
        assert_eq!(years_between(1, 2), vec![1]);
    }
}
