//! Pairs Jellyfin items with engine items: provider ids first, then the file path (the Jellyfin mount
//! prefix is ignored), then name and year; seasons and episodes through their series and numbers.
//! A pair is made only when exactly one engine item fits; an ambiguous item stays unmatched.

use std::collections::{BTreeMap, HashMap};

use engine_domain::{Id, Provider, Result};
use rusqlite::Connection;

use crate::source::{MusicKind, SrcDb, SrcItem, SrcKind, SrcTrack};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Provider,
    Path,
    Name,
    Structure,
}

#[derive(Debug, Clone)]
pub struct EItem {
    pub id: Id,
    pub library: Id,
    pub kind: String,
    pub parent: Option<Id>,
    pub title: String,
    pub year: Option<i32>,
    pub content_key: String,
    pub added_at: i64,
    pub pinned: bool,
    pub season: Option<i32>,
    pub number: Option<i32>,
    pub end_number: Option<i32>,
}

#[derive(Debug, Default)]
pub struct EIndex {
    pub items: Vec<EItem>,
    /// Absolute file paths of an item.
    pub files: HashMap<Id, Vec<String>>,
    pub providers: HashMap<Id, Vec<(Provider, String)>>,
    /// Titles whose TMDB match is settled: fixed by hand, or by an import before.
    pub fixed: std::collections::HashSet<Id>,
    pub libraries: Vec<(Id, String)>,
    /// Music tracks (only read for audio playlists).
    pub tracks: Vec<ETrack>,
    /// Artists and albums (their user data is keyed like any item's).
    pub music: Vec<EMusic>,
    pub collections: Vec<ECollection>,
    /// `(owner, lower-case name)` of every playlist the engine has.
    pub playlists: std::collections::HashSet<(Id, String)>,
}

/// An artist or album of the engine; `parent_title` is the album's artist.
#[derive(Debug, Clone)]
pub struct EMusic {
    pub kind: MusicKind,
    pub title: String,
    pub parent_title: Option<String>,
    pub content_key: String,
}

/// A music track of the engine.
#[derive(Debug, Clone)]
pub struct ETrack {
    pub id: Id,
    pub content_key: String,
    pub title: String,
    pub album: Option<String>,
}

/// A collection (box set) item of the engine and its members.
#[derive(Debug, Clone)]
pub struct ECollection {
    pub id: Id,
    pub library: Id,
    pub title_lc: String,
    pub members: std::collections::HashSet<Id>,
}

fn db<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(engine_db::sql::map_sql)
}

fn get_id(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Id> {
    engine_db::sql::get_id(r, i)
}

pub fn read_engine(c: &Connection) -> Result<EIndex> {
    let mut ix = EIndex::default();
    {
        let mut st = db(c.prepare(
            "SELECT i.id, i.library_id, ulower(i.title) FROM item i JOIN collection k ON k.item_id = i.id \
             WHERE i.missing_since IS NULL ORDER BY i.rowid",
        ))?;
        let rows = db(st.query_map([], |r| {
            Ok(ECollection {
                id: get_id(r, 0)?,
                library: get_id(r, 1)?,
                title_lc: r.get(2)?,
                members: Default::default(),
            })
        }))?;
        for row in rows {
            ix.collections.push(db(row)?);
        }
        let mut st = db(c.prepare("SELECT collection_id, item_id FROM collection_item"))?;
        let rows = db(st.query_map([], |r| Ok((get_id(r, 0)?, get_id(r, 1)?))))?;
        for row in rows {
            let (col, item) = db(row)?;
            if let Some(k) = ix.collections.iter_mut().find(|k| k.id == col) {
                k.members.insert(item);
            }
        }
    }
    {
        let mut st = db(c.prepare("SELECT user_id, ulower(name) FROM playlist"))?;
        let rows = db(st.query_map([], |r| Ok((get_id(r, 0)?, r.get::<_, String>(1)?))))?;
        for row in rows {
            ix.playlists.insert(db(row)?);
        }
    }
    {
        let mut st = db(c.prepare(
            "SELECT i.id, i.library_id, i.kind, i.parent_id, i.title, i.year, i.content_key, i.added_at, i.added_pinned, \
                    COALESCE(s.number, e.season_number), e.number, e.end_number \
             FROM item i LEFT JOIN season s ON s.item_id = i.id LEFT JOIN episode e ON e.item_id = i.id \
             WHERE i.missing_since IS NULL AND i.kind IN ('movie','series','season','episode') ORDER BY i.rowid",
        ))?;
        let rows = db(st.query_map([], |r| {
            Ok(EItem {
                id: get_id(r, 0)?,
                library: get_id(r, 1)?,
                kind: r.get(2)?,
                parent: engine_db::sql::get_opt_id(r, 3)?,
                title: r.get(4)?,
                year: r.get(5)?,
                content_key: r.get(6)?,
                added_at: r.get(7)?,
                pinned: r.get::<_, i64>(8)? != 0,
                season: r.get(9)?,
                number: r.get(10)?,
                end_number: r.get(11)?,
            })
        }))?;
        for row in rows {
            ix.items.push(db(row)?);
        }
    }
    {
        let mut st = db(c.prepare(
            "SELECT t.id, t.content_key, t.title, a.title FROM item t JOIN track k ON k.item_id = t.id \
             LEFT JOIN item a ON a.id = k.album_id WHERE t.missing_since IS NULL ORDER BY t.rowid",
        ))?;
        let rows = db(st.query_map([], |r| {
            Ok(ETrack {
                id: get_id(r, 0)?,
                content_key: r.get(1)?,
                title: r.get(2)?,
                album: r.get(3)?,
            })
        }))?;
        for row in rows {
            ix.tracks.push(db(row)?);
        }
    }
    {
        let mut st = db(c.prepare(
            "SELECT i.kind, i.title, p.title, i.content_key FROM item i LEFT JOIN item p ON p.id = i.parent_id \
             WHERE i.missing_since IS NULL AND i.kind IN ('artist','album') ORDER BY i.rowid",
        ))?;
        let rows = db(st.query_map([], |r| {
            Ok(EMusic {
                kind: if r.get::<_, String>(0)? == "artist" {
                    MusicKind::Artist
                } else {
                    MusicKind::Album
                },
                title: r.get(1)?,
                parent_title: r.get(2)?,
                content_key: r.get(3)?,
            })
        }))?;
        for row in rows {
            ix.music.push(db(row)?);
        }
    }
    {
        let mut st = db(c.prepare(
            "SELECT f.item_id, d.path, f.name FROM file f JOIN dir d ON d.id = f.dir_id \
             WHERE f.item_id IS NOT NULL AND f.missing_since IS NULL",
        ))?;
        let rows = db(st.query_map([], |r| {
            Ok((
                get_id(r, 0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }))?;
        for row in rows {
            let (id, dir, name) = db(row)?;
            ix.files
                .entry(id)
                .or_default()
                .push(format!("{}/{}", dir.trim_end_matches('/'), name));
        }
    }
    {
        let mut st = db(c.prepare(
            "SELECT item_id, provider, external_id, COALESCE(confidence, 0) >= 1 FROM provider_ref",
        ))?;
        let rows = db(st.query_map([], |r| {
            Ok((
                get_id(r, 0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
            ))
        }))?;
        for row in rows {
            let (id, p, v, sure) = db(row)?;
            if let Ok(p) = p.parse::<Provider>() {
                if sure && p == Provider::Tmdb {
                    ix.fixed.insert(id);
                }
                ix.providers.entry(id).or_default().push((p, v));
            }
        }
    }
    {
        let mut st = db(c.prepare("SELECT id, name FROM library ORDER BY rowid"))?;
        let rows = db(st.query_map([], |r| Ok((get_id(r, 0)?, r.get::<_, String>(1)?))))?;
        for row in rows {
            ix.libraries.push(db(row)?);
        }
    }
    Ok(ix)
}

/// `Show (2019) [tvdb-1]` and `show` match; punctuation, case and a trailing year are ignored.
pub fn norm_name(s: &str) -> String {
    let mut text = s.trim().to_owned();
    // Trailing `[tag]` groups and a `(1999)` year are not part of the name; `(US)` is.
    loop {
        let t = text.trim_end().to_owned();
        let cut = if t.ends_with(']') {
            t.rfind('[')
        } else if t.ends_with(')') {
            t.rfind('(').filter(|&a| {
                let inner = &t[a + 1..t.len() - 1];
                inner.len() == 4 && inner.chars().all(|c| c.is_ascii_digit())
            })
        } else {
            None
        };
        match cut {
            Some(a) => text.truncate(a),
            None => break,
        }
    }
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parts(path: &str) -> Vec<String> {
    path.split(['/', '\\'])
        .filter(|p| !p.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn tail(path: &str, n: usize) -> Option<String> {
    let p = parts(path);
    (p.len() >= n && n > 0).then(|| p[p.len() - n..].join("/"))
}

fn unique<T: PartialEq + Copy>(v: impl IntoIterator<Item = T>) -> Option<T> {
    let mut out: Vec<T> = Vec::new();
    for x in v {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    (out.len() == 1).then(|| out[0])
}

#[derive(Debug, Default)]
pub struct Matches {
    pub map: HashMap<Id, (Id, Method)>,
}

struct Ctx<'a> {
    jf: &'a SrcDb,
    e: &'a EIndex,
    path_maps: &'a [(String, String)],
    by_prov: HashMap<(&'static str, Provider, String), Vec<Id>>,
    by_full: HashMap<String, Vec<Id>>,
    by_tail3: HashMap<String, Vec<Id>>,
    by_tail2: HashMap<String, Vec<Id>>,
    by_name: HashMap<(&'static str, String), Vec<usize>>,
    series_of: HashMap<Id, Id>,
    by_structure: HashMap<(Id, i32, i32), Vec<Id>>,
    seasons: HashMap<(Id, i32), Vec<Id>>,
}

fn kind_str(k: SrcKind) -> &'static str {
    k.label()
}

fn build<'a>(jf: &'a SrcDb, e: &'a EIndex, path_maps: &'a [(String, String)]) -> Ctx<'a> {
    let kinds: HashMap<Id, &str> = e.items.iter().map(|i| (i.id, i.kind.as_str())).collect();
    let parents: HashMap<Id, Option<Id>> = e.items.iter().map(|i| (i.id, i.parent)).collect();
    let mut series_of = HashMap::new();
    for i in &e.items {
        if i.kind == "episode" || i.kind == "season" {
            let mut cur = i.parent;
            for _ in 0..4 {
                let Some(p) = cur else { break };
                if kinds.get(&p) == Some(&"series") {
                    series_of.insert(i.id, p);
                    break;
                }
                cur = parents.get(&p).copied().flatten();
            }
        }
    }
    let mut c = Ctx {
        jf,
        e,
        path_maps,
        by_prov: HashMap::new(),
        by_full: HashMap::new(),
        by_tail3: HashMap::new(),
        by_tail2: HashMap::new(),
        by_name: HashMap::new(),
        series_of,
        by_structure: HashMap::new(),
        seasons: HashMap::new(),
    };
    for (idx, i) in e.items.iter().enumerate() {
        let k: &'static str = match i.kind.as_str() {
            "movie" => "movie",
            "series" => "series",
            "season" => "season",
            _ => "episode",
        };
        for (p, v) in e.providers.get(&i.id).into_iter().flatten() {
            c.by_prov.entry((k, *p, v.clone())).or_default().push(i.id);
        }
        if k == "movie" || k == "series" {
            c.by_name
                .entry((k, norm_name(&i.title)))
                .or_default()
                .push(idx);
        }
        if k == "movie" || k == "episode" {
            for f in e.files.get(&i.id).into_iter().flatten() {
                c.by_full.entry(parts(f).join("/")).or_default().push(i.id);
                if let Some(t) = tail(f, 3) {
                    c.by_tail3.entry(t).or_default().push(i.id);
                }
                if let Some(t) = tail(f, 2) {
                    c.by_tail2.entry(t).or_default().push(i.id);
                }
            }
        }
        if k == "episode"
            && let (Some(s), Some(season), Some(n)) = (c.series_of.get(&i.id), i.season, i.number)
        {
            for no in n..=i.end_number.unwrap_or(n).max(n).min(n + 50) {
                c.by_structure
                    .entry((*s, season, no))
                    .or_default()
                    .push(i.id);
            }
        }
        if k == "season"
            && let (Some(s), Some(n)) = (c.series_of.get(&i.id), i.season)
        {
            c.seasons.entry((*s, n)).or_default().push(i.id);
        }
    }
    c
}

impl Ctx<'_> {
    fn by_provider(&self, it: &SrcItem) -> Option<Id> {
        let k = kind_str(it.kind);
        // Order of trust: TMDB, IMDb, TVDB. The first provider that names exactly one item wins.
        for want in [Provider::Tmdb, Provider::Imdb, Provider::Tvdb] {
            for (p, v) in &it.providers {
                if *p == want
                    && let Some(ids) = self.by_prov.get(&(k, *p, v.clone()))
                    && let Some(id) = unique(ids.iter().copied())
                {
                    return Some(id);
                }
            }
        }
        None
    }

    fn by_path(&self, it: &SrcItem) -> Option<Id> {
        let p = it.path.as_deref()?;
        for (from, to) in self.path_maps {
            if let Some(rest) = p.strip_prefix(from.as_str()) {
                let full = format!(
                    "{}/{}",
                    to.trim_end_matches('/'),
                    rest.trim_start_matches('/')
                );
                if let Some(ids) = self.by_full.get(&parts(&full).join("/"))
                    && let Some(id) = unique(ids.iter().copied())
                {
                    return Some(id);
                }
            }
        }
        // Without a usable map the last folders and the file name decide.
        if let Some(t) = tail(p, 3)
            && let Some(ids) = self.by_tail3.get(&t)
        {
            return unique(ids.iter().copied());
        }
        let t = tail(p, 2)?;
        unique(self.by_tail2.get(&t)?.iter().copied())
    }

    fn by_name(&self, it: &SrcItem) -> Option<Id> {
        let cands = self
            .by_name
            .get(&(kind_str(it.kind), norm_name(&it.name)))?;
        let fit: Vec<Id> = cands
            .iter()
            .map(|&i| &self.e.items[i])
            .filter(|c| match (c.year, it.year) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            })
            .map(|c| c.id)
            .collect();
        unique(fit)
    }
}

pub fn match_all(jf: &SrcDb, e: &EIndex, path_maps: &[(String, String)]) -> Matches {
    let c = build(jf, e, path_maps);
    let mut m: HashMap<Id, (Id, Method)> = HashMap::new();
    let items: Vec<&SrcItem> = jf.items.iter().collect();
    let of = |k: SrcKind| items.iter().copied().filter(move |i| i.kind == k);

    let by_provider = |m: &mut HashMap<Id, (Id, Method)>| {
        for it in of(SrcKind::Series).chain(of(SrcKind::Movie)) {
            if !m.contains_key(&it.id)
                && let Some(id) = c.by_provider(it)
            {
                m.insert(it.id, (id, Method::Provider));
            }
        }
    };
    let by_path = |m: &mut HashMap<Id, (Id, Method)>| {
        for it in of(SrcKind::Movie).chain(of(SrcKind::Episode)) {
            if !m.contains_key(&it.id)
                && let Some(id) = c.by_path(it)
            {
                m.insert(it.id, (id, Method::Path));
            }
        }
    };
    if jf.path_first {
        by_path(&mut m);
        by_provider(&mut m);
    } else {
        by_provider(&mut m);
        by_path(&mut m);
    }
    // Episodes matched by file vote for their series.
    let mut votes: HashMap<Id, Vec<Id>> = HashMap::new();
    for it in of(SrcKind::Episode) {
        if let (Some((eid, _)), Some(s)) = (m.get(&it.id), src_series(jf, it))
            && let Some(es) = c.series_of.get(eid)
        {
            votes.entry(s).or_default().push(*es);
        }
    }
    for it in of(SrcKind::Series) {
        if !m.contains_key(&it.id) {
            if let Some(v) = votes.get(&it.id) {
                let mut count: BTreeMap<Id, usize> = BTreeMap::new();
                for s in v {
                    *count.entry(*s).or_default() += 1;
                }
                let top = count.values().copied().max().unwrap_or(0);
                if let Some(best) =
                    unique(count.iter().filter(|(_, n)| **n == top).map(|(k, _)| *k))
                {
                    m.insert(it.id, (best, Method::Path));
                    continue;
                }
            }
            if let Some(id) = c.by_name(it) {
                m.insert(it.id, (id, Method::Name));
            }
        }
    }
    for it in of(SrcKind::Movie) {
        if !m.contains_key(&it.id)
            && let Some(id) = c.by_name(it)
        {
            m.insert(it.id, (id, Method::Name));
        }
    }
    for it in of(SrcKind::Season) {
        if let (Some(s), Some(n)) = (src_series(jf, it), it.index)
            && let Some((es, _)) = m.get(&s).copied()
            && let Some(ids) = c.seasons.get(&(es, n))
            && let Some(id) = unique(ids.iter().copied())
        {
            m.insert(it.id, (id, Method::Structure));
        }
    }
    for it in of(SrcKind::Episode) {
        if m.contains_key(&it.id) {
            continue;
        }
        if let (Some(s), Some(season), Some(n)) = (src_series(jf, it), it.parent_index, it.index)
            && let Some((es, _)) = m.get(&s).copied()
            && let Some(ids) = c.by_structure.get(&(es, season, n))
            && let Some(id) = unique(ids.iter().copied())
        {
            m.insert(it.id, (id, Method::Structure));
        }
    }
    // Keep the borrow checker honest about unused fields in Ctx.
    let _ = (&c.jf, &c.path_maps);
    Matches { map: m }
}

/// The series of a Jellyfin season or episode: its `SeriesId`, else the parent chain.
pub fn src_series(jf: &SrcDb, it: &SrcItem) -> Option<Id> {
    if it.kind == SrcKind::Series {
        return Some(it.id);
    }
    if let Some(s) = it.series_id {
        return Some(s);
    }
    let by_id: HashMap<Id, &SrcItem> = jf.items.iter().map(|i| (i.id, i)).collect();
    let mut cur = it.parent_id;
    for _ in 0..4 {
        let p = by_id.get(&cur?)?;
        if p.kind == SrcKind::Series {
            return Some(p.id);
        }
        cur = p.parent_id;
    }
    None
}

/// Pairs the music tracks of audio playlists with engine tracks: file path first (path maps, then the
/// last folders and the file name), then track title plus album. Only a single fitting track is a match.
pub fn match_tracks(jf: &SrcDb, e: &EIndex, path_maps: &[(String, String)]) -> HashMap<Id, Id> {
    match_track_list(&jf.tracks, e, path_maps)
}

/// The same for any list of source tracks: source track id -> engine track id.
pub fn match_track_list(
    tracks: &[SrcTrack],
    e: &EIndex,
    path_maps: &[(String, String)],
) -> HashMap<Id, Id> {
    let mut by_full: HashMap<String, Vec<Id>> = HashMap::new();
    let mut by_tail3: HashMap<String, Vec<Id>> = HashMap::new();
    let mut by_tail2: HashMap<String, Vec<Id>> = HashMap::new();
    let mut by_name: HashMap<(String, String), Vec<Id>> = HashMap::new();
    for t in &e.tracks {
        for f in e.files.get(&t.id).into_iter().flatten() {
            by_full.entry(parts(f).join("/")).or_default().push(t.id);
            if let Some(x) = tail(f, 3) {
                by_tail3.entry(x).or_default().push(t.id);
            }
            if let Some(x) = tail(f, 2) {
                by_tail2.entry(x).or_default().push(t.id);
            }
        }
        by_name
            .entry((
                norm_name(&t.title),
                norm_name(t.album.as_deref().unwrap_or_default()),
            ))
            .or_default()
            .push(t.id);
    }
    let mut out = HashMap::new();
    for t in tracks {
        let by_path = t.path.as_deref().and_then(|p| {
            for (from, to) in path_maps {
                if let Some(rest) = p.strip_prefix(from.as_str()) {
                    let full = format!(
                        "{}/{}",
                        to.trim_end_matches('/'),
                        rest.trim_start_matches('/')
                    );
                    if let Some(id) = by_full
                        .get(&parts(&full).join("/"))
                        .and_then(|v| unique(v.iter().copied()))
                    {
                        return Some(id);
                    }
                }
            }
            if let Some(ids) = tail(p, 3).and_then(|x| by_tail3.get(&x)) {
                return unique(ids.iter().copied());
            }
            unique(by_tail2.get(&tail(p, 2)?)?.iter().copied())
        });
        let found = by_path.or_else(|| {
            let key = (
                norm_name(&t.title),
                norm_name(t.album.as_deref().unwrap_or_default()),
            );
            unique(by_name.get(&key)?.iter().copied())
        });
        if let Some(id) = found {
            out.insert(t.id, id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_ignore_case_punctuation_and_trailing_year() {
        assert_eq!(
            norm_name("The Office (US) (2005)"),
            norm_name("the office us")
        );
        assert_eq!(norm_name("Show [tvdb-1]"), "show");
        assert_eq!(norm_name("Amélie"), "amélie");
        assert_ne!(norm_name("Dune"), norm_name("Dune Part Two"));
    }

    #[test]
    fn tails_ignore_the_mount_prefix() {
        assert_eq!(
            tail("/media/Filme/Heat (1995)/Heat.mkv", 3),
            Some("filme/heat (1995)/heat.mkv".into())
        );
        assert_eq!(
            tail("D:\\Filme\\Heat (1995)\\Heat.mkv", 3),
            Some("filme/heat (1995)/heat.mkv".into())
        );
        assert_eq!(tail("a.mkv", 2), None);
    }
}
