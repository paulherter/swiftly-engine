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
    // Each with the artist as written, which tells two apart that differ in case only.
    let mut by_pair: HashMap<(String, String), Vec<(&str, &str)>> = HashMap::new();
    let mut by_title: HashMap<String, Vec<(&str, &str)>> = HashMap::new();
    let mut by_artist: HashMap<String, Vec<(&str, &str)>> = HashMap::new();
    for g in &ix.music {
        match g.kind {
            MusicKind::Album => {
                let by = g.parent_title.as_deref().unwrap_or_default();
                by_pair
                    .entry((norm_name(&g.title), norm_name(by)))
                    .or_default()
                    .push((by, &g.content_key));
                by_title
                    .entry(norm_name(&g.title))
                    .or_default()
                    .push((by, &g.content_key));
            }
            MusicKind::Artist => by_artist
                .entry(norm_name(&g.title))
                .or_default()
                .push((&g.title, &g.content_key)),
            MusicKind::Track => {}
        }
    }
    let one = |v: Option<&Vec<(&str, &str)>>, written: &str| {
        let all = v?;
        let mut exact = all.iter().filter(|(by, _)| *by == written);
        match (all.as_slice(), exact.next(), exact.next()) {
            ([(_, k)], ..) | (_, Some((_, k)), None) => Some((*k).to_owned()),
            _ => None,
        }
    };
    for m in &jf.music {
        let key = match m.kind {
            MusicKind::Track => continue,
            MusicKind::Artist => one(by_artist.get(&norm_name(&m.name)), &m.name),
            MusicKind::Album => match m.artist.as_deref() {
                Some(a) => one(by_pair.get(&(norm_name(&m.name), norm_name(a))), a),
                None => one(by_title.get(&norm_name(&m.name)), ""),
            },
        };
        if let Some(k) = key {
            out.insert(m.id, k);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::EMusic;
    use crate::source::SrcMusic;

    /// The favourite LISA of the old server is not LiSA, and an album of hers not one of the same
    /// title by somebody else.
    #[test]
    fn artists_and_albums_of_one_name_go_to_the_one_written_like_them() {
        let engine = |kind, title: &str, by: Option<&str>| EMusic {
            kind,
            title: title.into(),
            parent_title: by.map(Into::into),
            content_key: format!("{title}/{}", by.unwrap_or_default()),
        };
        let (artist, album) = (MusicKind::Artist, MusicKind::Album);
        let ix = EIndex {
            music: vec![
                engine(artist, "LiSA", None),
                engine(artist, "LISA", None),
                engine(artist, "Abba", None),
                engine(album, "Best", Some("LiSA")),
                engine(album, "Best", Some("LISA")),
                engine(album, "LANDER", Some("LiSA")),
            ],
            ..EIndex::default()
        };
        let source = |n: u8, kind, name: &str, by: Option<&str>| SrcMusic {
            id: Id::from_bytes([n; 16]),
            kind,
            name: name.into(),
            path: None,
            album: None,
            artist: by.map(Into::into),
        };
        let jf = SrcDb {
            music: vec![
                source(1, artist, "LISA", None),
                source(2, artist, "lisa", None),
                source(3, artist, "ABBA", None),
                source(4, album, "Best", Some("LISA")),
                source(5, album, "LANDER", Some("Somebody")),
                source(6, album, "LANDER", None),
            ],
            ..SrcDb::default()
        };
        let got = match_music(&jf, &ix, &[]);
        let key = |n: u8| got.get(&Id::from_bytes([n; 16])).map(String::as_str);
        assert_eq!(key(1), Some("LISA/"));
        assert_eq!(key(2), None, "either of them");
        assert_eq!(key(3), Some("Abba/"));
        assert_eq!(key(4), Some("Best/LISA"));
        assert_eq!(key(5), None, "somebody else's album");
        assert_eq!(key(6), Some("LANDER/LiSA"));
    }
}
