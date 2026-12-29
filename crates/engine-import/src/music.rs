//! Music state of a person (favourite artist, album or track; played tracks; a resume point in a track or audiobook-like
//! file) from another server. The readers hand over the artists, albums and tracks that carry state (`SrcDb::music`,
//! `SrcDb::music_data`); here they are paired with the engine's own music items and become ordinary user-data rows
//! keyed by the engine item's `content_key`, exactly like movies and episodes. A pair is made only when one engine item fits.

use std::collections::{BTreeMap, HashMap, HashSet};

use swiftly_proto::Id;

use crate::matcher::{EIndex, norm_name};
use crate::source::{MusicKind, SrcData, SrcDb, SrcMusic};

/// The first of the album artists a source writes as `A|B` (Jellyfin) or hands over as one name.
pub(crate) fn first_artist(names: &str) -> Option<String> {
    names
        .split('|')
        .map(str::trim)
        .find(|n| !n.is_empty())
        .map(str::to_owned)
}

/// Keeps the music items that carry state: `found` are the candidates a reader looked up for the ids of `rows`.
/// Rows of items that are neither a title nor music stay counted as skipped.
pub(crate) fn attach(db: &mut SrcDb, found: Vec<SrcMusic>, rows: Vec<SrcData>) {
    let have: HashSet<Id> = found.iter().map(|m| m.id).collect();
    let mut used: HashSet<Id> = HashSet::new();
    for r in rows {
        if have.contains(&r.item) {
            used.insert(r.item);
            db.music_data.push(r);
        } else {
            db.skipped_data_rows += 1;
        }
    }
    let mut seen: HashSet<Id> = HashSet::new();
    db.music.extend(
        found
            .into_iter()
            .filter(|m| used.contains(&m.id) && seen.insert(m.id)),
    );
}

/// State rows by (item, person).
pub(crate) type Rows = BTreeMap<(Id, Id), SrcData>;

/// Splits folded state rows into those of known titles and the rest (music or nothing we read).
pub(crate) fn split_rows(folded: Rows, known: &HashSet<Id>) -> (Rows, Rows) {
    folded
        .into_iter()
        .partition(|((item, _), _)| known.contains(item))
}

/// Source music item id -> the engine item's `content_key`.
pub(crate) fn match_music(
    jf: &SrcDb,
    ix: &EIndex,
    path_maps: &[(String, String)],
) -> HashMap<Id, String> {
    let mut out: HashMap<Id, String> = HashMap::new();
    if jf.music.is_empty() {
        return out;
    }
    // Tracks: by file path, then by title and album (the same rule as for playlists).
    let tracks: Vec<_> = jf
        .music
        .iter()
        .filter(|m| m.kind == MusicKind::Track)
        .map(SrcMusic::as_track)
        .collect();
    let by_id: HashMap<Id, &str> = ix
        .tracks
        .iter()
        .map(|t| (t.id, t.content_key.as_str()))
        .collect();
    for (src, e) in crate::matcher::match_track_list(&tracks, ix, path_maps) {
        if let Some(k) = by_id.get(&e) {
            out.insert(src, (*k).to_owned());
        }
    }
    // Albums: title plus album artist; a source without an artist matches by title alone when that is unique.
    let mut by_pair: HashMap<(String, String), Vec<&str>> = HashMap::new();
    let mut by_title: HashMap<String, Vec<&str>> = HashMap::new();
    let mut by_artist: HashMap<String, Vec<&str>> = HashMap::new();
    for g in &ix.music {
        match g.kind {
            MusicKind::Album => {
                by_pair
                    .entry((
                        norm_name(&g.title),
                        norm_name(g.parent_title.as_deref().unwrap_or_default()),
                    ))
                    .or_default()
                    .push(&g.content_key);
                by_title
                    .entry(norm_name(&g.title))
                    .or_default()
                    .push(&g.content_key);
            }
            MusicKind::Artist => by_artist
                .entry(norm_name(&g.title))
                .or_default()
                .push(&g.content_key),
            MusicKind::Track => {}
        }
    }
    let one = |v: Option<&Vec<&str>>| match v.map(Vec::as_slice) {
        Some([k]) => Some((*k).to_owned()),
        _ => None,
    };
    for m in &jf.music {
        let key = match m.kind {
            MusicKind::Track => continue,
            MusicKind::Artist => one(by_artist.get(&norm_name(&m.name))),
            MusicKind::Album => m
                .artist
                .as_deref()
                .and_then(|a| one(by_pair.get(&(norm_name(&m.name), norm_name(a)))))
                .or_else(|| one(by_title.get(&norm_name(&m.name)))),
        };
        if let Some(k) = key {
            out.insert(m.id, k);
        }
    }
    out
}
