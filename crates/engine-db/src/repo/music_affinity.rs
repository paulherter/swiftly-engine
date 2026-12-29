//! Similar music (migration 0049): artist neighbours and track co-listening, both derived from
//! the library and the play log in one pass each. Static SQL, bound values only.

use std::collections::{HashMap, HashSet};

use engine_domain::music_affinity::AffinityCounts;
use engine_domain::{Id, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

const DAY_MS: i64 = 86_400_000;
/// Plays this close together (same person) count as played together.
const WINDOW_MS: i64 = 30 * 60_000;
/// Only the last year of plays is read.
const HISTORY_MS: i64 = 365 * DAY_MS;
/// A pair needs this many co-plays to count.
const MIN_PAIRS: u32 = 3;
/// A fast skipper does not pair every track with the next 100: look this far ahead at most.
const AHEAD_MAX: usize = 20;
/// Neighbours kept per artist.
const TOP_ARTISTS: usize = 20;
/// A genre shared by more artists than this says nothing; it is left out of the pair scan.
const GENRE_ARTISTS_MAX: usize = 300;
/// Co-listen counts at this size (sum over the pair) give the full weight 1.0.
const COLISTEN_FULL: f64 = 50.0;
/// Track co-listen weight is full at this many co-plays.
const TRACK_FULL: f64 = 20.0;
const SKIP_DAYS: i64 = 90;
pub const SOURCE_LOCAL: &str = "local";

/// What a rebuild computed, before it is written.
#[derive(Debug, Default)]
pub struct Built {
    /// (a, b, w) with w in 0..1, both directions, top neighbours per `a`.
    pub artists: Vec<(Id, Id, f32)>,
    /// (a, b, n), both directions.
    pub tracks: Vec<(Id, Id, u32)>,
}

fn opt_id(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<Id>> {
    let v: Option<Vec<u8>> = r.get(i)?;
    Ok(v.and_then(|v| <[u8; 16]>::try_from(v.as_slice()).ok())
        .map(Id::from_bytes))
}

fn pair(a: Id, b: Id) -> (Id, Id) {
    if a < b { (a, b) } else { (b, a) }
}

/// Tracks played within 30 minutes of each other by one person, pooled over everybody.
fn track_pairs(c: &Connection, now: i64) -> Result<HashMap<(Id, Id), u32>> {
    let mut st = c
        .prepare_cached(
            "SELECT e.user_id, e.item_id, e.at FROM play_event e \
             JOIN item i ON i.id = e.item_id AND i.kind = 'track' \
             WHERE e.kind = 'start' AND e.at >= ?1 ORDER BY e.user_id, e.at",
        )
        .db()?;
    let rows = st
        .query_map([now - HISTORY_MS], |r| {
            Ok((get_id(r, 0)?, get_id(r, 1)?, r.get::<_, i64>(2)?))
        })
        .db()?;
    let mut ev: Vec<(Id, Id, i64)> = Vec::new();
    for r in rows {
        ev.push(r.db()?);
    }
    let mut out: HashMap<(Id, Id), u32> = HashMap::new();
    let mut from = 0;
    while from < ev.len() {
        let user = ev[from].0;
        let to = from + ev[from..].iter().take_while(|e| e.0 == user).count();
        let run = &ev[from..to];
        for (i, a) in run.iter().enumerate() {
            for b in run[i + 1..].iter().take(AHEAD_MAX) {
                if b.2 - a.2 > WINDOW_MS {
                    break;
                }
                if a.1 != b.1 {
                    *out.entry(pair(a.1, b.1)).or_insert(0) += 1;
                }
            }
        }
        from = to;
    }
    out.retain(|_, n| *n >= MIN_PAIRS);
    Ok(out)
}

/// Computes both tables from the library and the play log. Reads only.
pub fn compute(c: &Connection, now: i64) -> Result<Built> {
    let tracks = track_pairs(c, now)?;

    // Track -> artist (track, album, artist tree).
    let mut st = c
        .prepare_cached(
            "SELECT t.id, al.parent_id FROM item t JOIN item al ON al.id = t.parent_id \
             WHERE t.kind = 'track' AND t.missing_since IS NULL AND al.parent_id IS NOT NULL",
        )
        .db()?;
    let mut artist_of: HashMap<Id, Id> = HashMap::new();
    for r in st
        .query_map([], |r| Ok((get_id(r, 0)?, get_id(r, 1)?)))
        .db()?
    {
        let (t, a) = r.db()?;
        artist_of.insert(t, a);
    }

    // Co-listening of artists: the sum of their tracks' pair counts.
    let mut colisten: HashMap<(Id, Id), f64> = HashMap::new();
    for ((x, y), n) in &tracks {
        if let (Some(ax), Some(ay)) = (artist_of.get(x), artist_of.get(y))
            && ax != ay
        {
            *colisten.entry(pair(*ax, *ay)).or_insert(0.0) += f64::from(*n);
        }
    }

    // Genres per artist: the artist's own, its albums' and its tracks'.
    let mut st = c
        .prepare_cached(
            "SELECT CASE i.kind WHEN 'artist' THEN i.id WHEN 'album' THEN i.parent_id \
                    ELSE al.parent_id END, lower(v.value) \
             FROM item_value v \
             JOIN item i ON i.id = v.item_id AND i.kind IN ('artist','album','track') \
                  AND i.missing_since IS NULL \
             LEFT JOIN item al ON al.id = i.parent_id AND i.kind = 'track' \
             WHERE v.kind = 'genre'",
        )
        .db()?;
    let mut genres: HashMap<Id, HashSet<String>> = HashMap::new();
    for r in st
        .query_map([], |r| Ok((opt_id(r, 0)?, r.get::<_, String>(1)?)))
        .db()?
    {
        if let (Some(a), g) = r.db()?
            && !g.trim().is_empty()
        {
            genres.entry(a).or_default().insert(g);
        }
    }
    let mut by_genre: HashMap<&str, Vec<Id>> = HashMap::new();
    for (a, gs) in &genres {
        for g in gs {
            by_genre.entry(g.as_str()).or_default().push(*a);
        }
    }
    let mut shared: HashMap<(Id, Id), u32> = HashMap::new();
    for list in by_genre.values().filter(|l| l.len() <= GENRE_ARTISTS_MAX) {
        for (i, a) in list.iter().enumerate() {
            for b in &list[i + 1..] {
                *shared.entry(pair(*a, *b)).or_insert(0) += 1;
            }
        }
    }

    // w = 0.5 genre overlap (Jaccard) + 0.5 co-listening (log-scaled).
    let mut w: HashMap<(Id, Id), f64> = HashMap::new();
    for ((a, b), n) in &shared {
        let (sa, sb) = (
            genres.get(a).map_or(0, HashSet::len),
            genres.get(b).map_or(0, HashSet::len),
        );
        let union = (sa + sb).saturating_sub(*n as usize).max(1);
        *w.entry((*a, *b)).or_insert(0.0) += 0.5 * f64::from(*n) / union as f64;
    }
    for (k, sum) in &colisten {
        *w.entry(*k).or_insert(0.0) +=
            0.5 * ((1.0 + sum).ln() / (1.0 + COLISTEN_FULL).ln()).min(1.0);
    }
    let mut near: HashMap<Id, Vec<(Id, f32)>> = HashMap::new();
    for ((a, b), v) in w {
        let v = v.clamp(0.0, 1.0) as f32;
        if v > 0.0 {
            near.entry(a).or_default().push((b, v));
            near.entry(b).or_default().push((a, v));
        }
    }
    let mut artists = Vec::new();
    for (a, mut list) in near {
        list.sort_by(|x, y| y.1.total_cmp(&x.1).then(x.0.cmp(&y.0)));
        list.truncate(TOP_ARTISTS);
        artists.extend(list.into_iter().map(|(b, v)| (a, b, v)));
    }
    let mut tracks_out = Vec::with_capacity(tracks.len() * 2);
    for ((a, b), n) in tracks {
        tracks_out.push((a, b, n));
        tracks_out.push((b, a, n));
    }
    Ok(Built {
        artists,
        tracks: tracks_out,
    })
}

/// Replaces the local rows with a fresh build.
pub fn replace(tx: &mut Tx<'_>, b: &Built) -> Result<AffinityCounts> {
    let c = tx.conn();
    c.execute(
        "DELETE FROM artist_affinity WHERE source = ?1",
        [SOURCE_LOCAL],
    )
    .db()?;
    c.execute("DELETE FROM track_colisten", []).db()?;
    {
        let mut ins = c
            .prepare_cached(
                "INSERT OR REPLACE INTO artist_affinity(a, b, w, source) VALUES (?1,?2,?3,?4)",
            )
            .db()?;
        for (a, o, w) in &b.artists {
            ins.execute(params![idb(a), idb(o), f64::from(*w), SOURCE_LOCAL])
                .db()?;
        }
        let mut ins = c
            .prepare_cached("INSERT OR REPLACE INTO track_colisten(a, b, n) VALUES (?1,?2,?3)")
            .db()?;
        for (a, o, n) in &b.tracks {
            ins.execute(params![idb(a), idb(o), n]).db()?;
        }
    }
    Ok(AffinityCounts {
        artist_pairs: b.artists.len(),
        track_pairs: b.tracks.len() / 2,
    })
}

pub fn related_artists(c: &Connection, artist: Id) -> Result<Vec<(Id, f32)>> {
    let mut st = c
        .prepare_cached("SELECT b, MAX(w) FROM artist_affinity WHERE a = ?1 GROUP BY b ORDER BY 2 DESC LIMIT 40")
        .db()?;
    let rows = st
        .query_map([idb(&artist)], |r| {
            Ok((get_id(r, 0)?, r.get::<_, f64>(1)?.clamp(0.0, 1.0) as f32))
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn colisten(c: &Connection, track: Id) -> Result<Vec<(Id, f32)>> {
    let mut st = c
        .prepare_cached("SELECT b, n FROM track_colisten WHERE a = ?1 ORDER BY n DESC LIMIT 200")
        .db()?;
    let rows = st
        .query_map([idb(&track)], |r| {
            let n: i64 = r.get(1)?;
            let w = ((1.0 + n as f64).ln() / (1.0 + TRACK_FULL).ln()).clamp(0.0, 1.0);
            Ok((get_id(r, 0)?, w as f32))
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn recent_tracks(c: &Connection, user: Id, limit: u32) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached(
            "SELECT item_id FROM play_event WHERE user_id = ?1 AND kind = 'start' \
             ORDER BY at DESC, rowid DESC LIMIT ?2",
        )
        .db()?;
    let rows = st
        .query_map(params![idb(&user), limit], |r| get_id(r, 0))
        .db()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in rows {
        let id = r.db()?;
        if seen.insert(id) {
            out.push(id);
        }
    }
    Ok(out)
}

pub fn early_skips(c: &Connection, user: Id, now: i64) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached(
            "SELECT DISTINCT e.item_id FROM play_event e \
             JOIN item i ON i.id = e.item_id AND i.kind = 'track' \
             WHERE e.user_id = ?1 AND e.kind = 'stop' AND e.at >= ?2 \
               AND COALESCE(NULLIF(i.runtime_ms, 0), \
                    (SELECT m.duration_ms FROM file f JOIN media_info m ON m.file_id = f.id \
                     WHERE f.item_id = i.id LIMIT 1), 0) > 0 \
               AND e.position_ms * 5 < COALESCE(NULLIF(i.runtime_ms, 0), \
                    (SELECT m.duration_ms FROM file f JOIN media_info m ON m.file_id = f.id \
                     WHERE f.item_id = i.id LIMIT 1), 0)",
        )
        .db()?;
    let rows = st
        .query_map(params![idb(&user), now - SKIP_DAYS * DAY_MS], |r| {
            get_id(r, 0)
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn pool_stamp(c: &Connection, user: Id) -> Result<(i64, i64, i64)> {
    let (rev, n): (i64, i64) = c
        .query_row(
            "SELECT COALESCE(MAX(rev), 0), COUNT(*) FROM item WHERE kind = 'track'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .db()?;
    let user_rev: i64 = c
        .query_row(
            "SELECT COALESCE(MAX(rev), 0) FROM user_item_data WHERE user_id = ?1",
            [idb(&user)],
            |r| r.get(0),
        )
        .db()?;
    Ok((rev, n, user_rev))
}
