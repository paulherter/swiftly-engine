//! Which artist a music file belongs to, when several go by one name.
//!
//! A name is the same whatever its case, signs, spaces and marks on Latin letters are ("Beyoncé",
//! "Beyonce"; "AC/DC", "ACDC"). The rule. The MusicBrainz id in the tags of a file is the artist; two
//! ids under one name are two artists. A file without an id belongs to the artist of the same name
//! that the first of these points names, and only when it names exactly one:
//!   1. the same album in the same folder (the discs of a box count as one folder),
//!   2. an album with the same release or release group id,
//!   3. the same artist folder: the topmost folder called like the artist (`LISA`, `LISA (Thailand)`),
//!   4. the name written exactly the same (`LiSA` is not `LISA`), then written the same but for what
//!      nobody means ([`written_apart`]); of two written the same the one whose artist folder has the
//!      same in brackets,
//!   5. the id somebody set by hand, or an online lookup found, for the artist or the album the file
//!      is under, then the one found for others in its folder.
//!
//! Files that none of it tells about are artists without an id. They are one by name, unless two
//! ways to write it that differ inside a word ("LISA", "LiSA") each have an artist folder of their own
//! (or are stored apart already): those are two, until a lookup finds that they are one. Nothing is
//! lost by that either way: what people did goes along (`ItemRepo::songs_have_moved`).
//!
//! The key of an artist is the name. It goes to whoever had it first (see `Name::claim`) and stays
//! theirs, so nothing changes for the many names that only one artist has; every other one has behind
//! the name what tells them apart: the id (`lisa:<id>`), or how they are written (`lisa:=LiSA`;
//! `lisa:-` in libraries of before).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use engine_domain::namesakes::{
    ARTIST_LOOKUP_CONFIDENCE, ArtistFix, Namesake, Namesakes, artist_part, as_written, one_name,
    written_apart,
};
use engine_domain::{Id, MusicTags, Result};
use swiftly_naming as naming;
use unicode_normalization::UnicodeNormalization;

use super::{UNKNOWN_ARTIST, VARIOUS_ARTISTS};
use crate::keys;

/// How a file is filed: what its tags say, else what its path does.
#[derive(Debug, Clone)]
pub(super) struct Filed {
    pub artist: String,
    pub album: String,
    /// The id of the artist in the tags.
    pub id: Option<String>,
}

/// The artist of a file.
#[derive(Debug, Clone)]
pub(super) struct Who {
    /// What keys are built from: the name, with what tells this artist from others behind it.
    pub part: String,
    pub id: Option<String>,
    pub title: String,
}

/// The name an item is filed under and its id. The artist item is the album artist, so its id is the
/// album artist id. The track artist's id stands in only when both are the same person (a compilation
/// never lends it).
pub(super) fn artist_id(t: &MusicTags, various: bool) -> Option<String> {
    let same = match (&t.album_artist, &t.artist) {
        (Some(a), Some(b)) => keys::norm(a) == keys::norm(b),
        (None, _) => !various,
        _ => false,
    };
    let lent = same.then(|| t.mb_artist_id.clone()).flatten();
    t.mb_album_artist_id.clone().or(lent)
}

/// Songs of one album in one folder whose tags say the same about the artist.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Place {
    dir: PathBuf,
    album: String,
    written: String,
    id: Option<String>,
}

/// An id that is not from a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Given {
    id: String,
    from: From,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum From {
    /// Somebody set it.
    Hand,
    /// A lookup found it for the album.
    Album,
    /// A lookup found it for the artist they are stored under.
    Artist,
}

#[derive(Debug, Clone, Default)]
struct Songs {
    releases: BTreeSet<String>,
    home: Option<PathBuf>,
    /// What the artist folder has in brackets behind the name.
    told: Option<String>,
    /// The folder that stands for the artist, also when it is not called quite like them.
    own_folder: Option<PathBuf>,
    given: Option<Given>,
    /// The artist they were last filed under.
    part: Option<String>,
    /// The one they are stored under.
    was: Option<String>,
}

impl Songs {
    fn at(roots: &[PathBuf], dir: &Path, name: &str) -> Songs {
        let (home, told) = home(roots, dir, name);
        let own_folder = home.clone().or_else(|| own_folder(roots, dir, name));
        Songs {
            home,
            told,
            own_folder,
            ..Songs::default()
        }
    }

    /// The id that is sure by itself.
    fn sure<'a>(&'a self, at: &'a Place) -> Option<&'a str> {
        let hand = self.given.as_ref().filter(|g| g.from == From::Hand);
        at.id.as_deref().or(hand.map(|g| g.id.as_str()))
    }
}

/// Whether songs of somebody known speak for the ones in question.
type Point<'a> = &'a dyn Fn(&Place, &Songs) -> bool;

/// Who some songs belong to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Whose {
    /// The artist with this id.
    Id(String),
    /// One without an id, by the place in [`Name::unknown`].
    Unknown(usize),
}

/// An artist without an id, and the key part they have.
#[derive(Debug, Clone)]
struct Nobody {
    part: String,
    written: String,
    /// Who they are among [`Name::unknown`]; none when no songs are theirs any more.
    is: Option<usize>,
}

/// Everybody of one name.
#[derive(Default)]
struct Name {
    /// The name without what people write in different ways: what the folders are compared with.
    plain: String,
    /// The name in keys.
    norm: String,
    songs: HashMap<Place, Songs>,
    /// Id -> key part.
    parts: HashMap<String, String>,
    nobodies: Vec<Nobody>,
    /// The artists without an id there are songs of: the ways their name is written.
    unknown: Vec<BTreeSet<String>>,
    whose: HashMap<Place, Whose>,
    /// Ids that files have, or that somebody set.
    sure: HashSet<String>,
    stored: Vec<Namesake>,
    /// Entries without an id that turned out to be somebody, with the key part of who it is.
    found: Vec<(Id, String)>,
    /// How many of them were handed out.
    told: usize,
}

impl Name {
    /// The id of the only one of `those` that the first point that names one names.
    fn named_by(
        &self,
        points: &[Point<'_>],
        those: &dyn Fn(&Place, &Songs) -> Option<String>,
    ) -> Option<String> {
        for fits in points {
            let mut ids = HashSet::new();
            for (p, s) in &self.songs {
                if fits(p, s)
                    && let Some(id) = those(p, s)
                {
                    ids.insert(id);
                }
            }
            if ids.len() == 1 {
                return ids.into_iter().next();
            }
        }
        None
    }

    /// `known`: the ids that are sure, and those a lookup found for an album.
    fn decide(&self, at: &Place, known: &HashSet<String>) -> Option<String> {
        let me = self.songs.get(at)?;
        if let Some(id) = me.sure(at) {
            return Some(id.to_owned());
        }
        if known.is_empty() {
            return None;
        }
        let folder = album_folder(&at.dir);
        let told = |s: &Songs| me.home.is_none() || s.told == me.told;
        let album: Point<'_> = &|p, _| p.album == at.album && album_folder(&p.dir) == folder;
        let home: Point<'_> = &|_, s| me.home.is_some() && s.home == me.home;
        let points: [Point<'_>; 5] = [
            album,
            &|_, s| !s.releases.is_disjoint(&me.releases),
            home,
            &|p, s| p.written == at.written && told(s),
            &|p, s| !written_apart(&p.written, &at.written) && told(s),
        ];
        if !self.sure.is_empty()
            && let Some(id) = self.named_by(&points, &|p, s| s.sure(p).map(str::to_owned))
        {
            return Some(id);
        }
        let given = |s: &Songs| {
            let id = s.given.as_ref().map(|g| &g.id);
            id.filter(|id| known.contains(*id)).cloned()
        };
        given(me).or_else(|| self.named_by(&[album, home], &|_, s| given(s)))
    }

    /// Works out whose all songs are. Whatever adds songs or takes some away calls it again.
    fn settle(&mut self) {
        let sure = self.songs.iter().filter_map(|(p, s)| s.sure(p));
        self.sure = sure.map(str::to_owned).collect();
        let mut known = self.sure.clone();
        let looked_up = self.songs.values().filter_map(|s| s.given.as_ref());
        known.extend(
            looked_up
                .filter(|g| g.from == From::Album)
                .map(|g| g.id.clone()),
        );
        let mut whose = HashMap::with_capacity(self.songs.len());
        let mut open: Vec<(&Place, &Songs)> = Vec::new();
        for (at, s) in &self.songs {
            match self.decide(at, &known) {
                Some(id) => {
                    whose.insert(at.clone(), Whose::Id(id));
                }
                None => open.push((at, s)),
            }
        }
        let (unknown, of) = apart(&open, &self.nobodies);
        for (at, _) in open {
            whose.insert(at.clone(), Whose::Unknown(of[at.written.as_str()]));
        }
        for n in &mut self.nobodies {
            n.is = (unknown.iter().position(|w| w.contains(&n.written))).or_else(|| {
                (unknown.iter()).position(|w| w.iter().any(|w| !written_apart(w, &n.written)))
            });
        }
        (self.whose, self.unknown) = (whose, unknown);
    }

    fn several(&self) -> bool {
        self.parts.len() + self.nobodies.len() > 1
    }

    /// Whether somebody has the bare name.
    fn taken(&self) -> bool {
        self.parts.values().any(|p| *p == self.norm)
            || self.nobodies.iter().any(|n| n.part == self.norm)
    }

    /// The key part of an artist.
    fn part(&mut self, whose: &Whose) -> String {
        let free = !self.taken();
        match whose {
            Whose::Id(id) => {
                if let Some(p) = self.parts.get(id) {
                    return p.clone();
                }
                let part = match free {
                    true => self.norm.clone(),
                    false => format!("{}:{id}", self.norm),
                };
                self.parts.insert(id.clone(), part.clone());
                part
            }
            Whose::Unknown(n) => {
                if let Some(known) = self.nobodies.iter().find(|k| k.is == Some(*n)) {
                    return known.part.clone();
                }
                let most = (self.songs.keys())
                    .filter(|at| self.whose.get(*at) == Some(whose))
                    .map(|at| at.written.as_str());
                let written = most_of(most).unwrap_or_default();
                let part = match free {
                    true => self.norm.clone(),
                    false => format!("{}:={}", self.norm, as_written(&written)),
                };
                self.nobodies.push(Nobody {
                    part: part.clone(),
                    written,
                    is: Some(*n),
                });
                part
            }
        }
    }

    /// Gives the entries of files without an id to the artist they are, before anything is filed.
    fn claim(&mut self) {
        if !self.whose.values().any(|w| matches!(w, Whose::Id(_))) {
            return;
        }
        let mut entries: Vec<String> = self.nobodies.iter().map(|n| n.part.clone()).collect();
        if entries.is_empty() && !self.taken() {
            entries.push(self.norm.clone());
        }
        for part in entries {
            self.claim_entry(&part);
        }
    }

    /// To the one written like its title, which is what people saw and liked. When none is, or
    /// several are, to the one with most of the songs, and only when nobody else has any left in it.
    /// Never to who is merely asked for first: that is the order of the folders.
    fn claim_entry(&mut self, entry_part: &str) {
        let bare = entry_part == self.norm;
        let key = format!("artist:{entry_part}");
        let entry = self.stored.iter().find(|a| a.logical_key == key);
        let title = entry.map(|a| written(&a.title));
        let (mut all_known, mut all_stored_known) = (true, true);
        let mut by_title: BTreeSet<String> = BTreeSet::new();
        let mut songs: HashMap<String, usize> = HashMap::new();
        let mut stored: HashMap<String, usize> = HashMap::new();
        for (at, s) in &self.songs {
            let here = s.was.as_deref() == Some(entry_part);
            let Some(Whose::Id(id)) = self.whose.get(at) else {
                all_known = false;
                all_stored_known &= !here;
                continue;
            };
            if title.as_ref() == Some(&at.written) {
                by_title.insert(id.clone());
            }
            if here {
                *stored.entry(id.clone()).or_default() += 1;
            }
            *songs.entry(id.clone()).or_default() += 1;
        }
        let most = |of: HashMap<String, usize>| {
            of.into_iter()
                .max_by(|(a, n), (b, m)| n.cmp(m).then_with(|| b.cmp(a)))
                .map(|(id, _)| id)
        };
        // Somebody who has an entry already is not meant by the title of this one.
        let new = |id: &String| !self.parts.contains_key(id);
        let named = by_title.pop_first().filter(|_| by_title.is_empty());
        let named = named.filter(new);
        let heir = named.or_else(|| match bare {
            true if all_known => most(songs).filter(new),
            _ => None,
        });
        // What was liked as nobody's goes along when all of its songs are somebody's.
        let heir = heir.or_else(|| most(stored).filter(|_| all_stored_known));
        let Some(id) = heir else {
            return;
        };
        let entry = entry.map(|a| a.id);
        if bare && new(&id) {
            self.nobodies.retain(|n| n.part != entry_part);
            self.parts.insert(id, entry_part.to_owned());
            return;
        }
        let Some(entry) = entry.filter(|e| !self.found.iter().any(|(f, _)| f == e)) else {
            return;
        };
        let part = match self.parts.get(&id) {
            Some(p) => p.clone(),
            None => {
                // The entry itself is theirs from now on.
                let part = format!("{}:{id}", self.norm);
                self.nobodies.retain(|n| n.part != entry_part);
                self.parts.insert(id, part.clone());
                for a in self.stored.iter_mut().filter(|a| a.id == entry) {
                    a.logical_key = format!("artist:{part}");
                }
                part
            }
        };
        self.found.push((entry, part));
    }

    /// What the library holds under the name: `old` is the key of an engine before NFC names.
    fn load(&mut self, all: Namesakes, old: Option<&str>, roots: &[PathBuf]) {
        let part_of = |key: &str| -> String {
            match old == Some(key) {
                true => self.norm.clone(),
                false => key.strip_prefix("artist:").unwrap_or(&self.norm).to_owned(),
            }
        };
        // How many albums of each id an artist has.
        let mut ids: Vec<HashMap<String, usize>> = vec![HashMap::new(); all.artists.len()];
        let mut ways: Vec<Vec<String>> = vec![Vec::new(); all.artists.len()];
        let mut songs = Vec::new();
        for s in all.songs {
            let by_tags = place(&s.dir, &s.tags);
            // Filed by the names of its folders or by a cue sheet: as its artist is called.
            let at = by_tags
                .filter(|p| plain(&p.written) == self.plain)
                .unwrap_or_else(|| Place {
                    dir: s.dir.clone(),
                    album: keys::norm(&s.album),
                    written: written(&all.artists[s.artist].title),
                    id: None,
                });
            match &at.id {
                Some(id) => *ids[s.artist].entry(id.clone()).or_default() += 1,
                None => ways[s.artist].push(at.written.clone()),
            }
            songs.push((s.artist, at, releases(&s.tags), s.looked_up));
        }
        let mut given: Vec<Option<Given>> = vec![None; all.artists.len()];
        for (i, a) in all.artists.iter().enumerate() {
            let part = part_of(&a.logical_key);
            let by_hand = |c: &Option<f64>| c.is_some_and(|c| c >= 1.0);
            let hand = a.mbid.as_ref().is_some_and(|(_, c)| by_hand(c));
            let give = |id: &String| {
                let from = if hand { From::Hand } else { From::Artist };
                Some(Given {
                    id: id.clone(),
                    from,
                })
            };
            // As the entry is called, if its songs are.
            let called = written(&a.title);
            let called = match ways[i].contains(&called) {
                true => called,
                false => most_of(ways[i].iter().map(String::as_str)).unwrap_or(called),
            };
            if let (_, Some(which)) = artist_part(&part) {
                if which == "-" || which.starts_with('=') {
                    self.nobodies.push(Nobody {
                        part,
                        written: called,
                        is: None,
                    });
                } else {
                    self.parts.entry(which.to_owned()).or_insert(part);
                }
                given[i] = a.mbid.as_ref().and_then(|(id, _)| give(id));
                continue;
            }
            // Whose the name is: the one it says, if the files know that id, else the one with most
            // of the albums. An id set by hand stands for the files as they are.
            let most = || {
                let by = ids[i]
                    .iter()
                    .max_by_key(|(id, n)| (**n, std::cmp::Reverse(*id)));
                by.map(|(id, _)| id.clone())
            };
            let sure = a.mbid.as_ref().filter(|(_, c)| c.is_none() || by_hand(c));
            let own = sure
                .map(|(id, _)| id.clone())
                .filter(|id| {
                    ids[i].contains_key(id) || (ids[i].is_empty() && (hand || ways[i].is_empty()))
                })
                .or_else(most);
            given[i] = match (&a.mbid, hand, &own) {
                (_, true, Some(own)) => give(own),
                (Some((id, Some(c))), false, _) if *c >= ARTIST_LOOKUP_CONFIDENCE => give(id),
                _ => None,
            };
            match own {
                Some(id) => {
                    self.parts.entry(id).or_insert(part);
                }
                None if !ways[i].is_empty() => self.nobodies.push(Nobody {
                    part,
                    written: called,
                    is: None,
                }),
                None => {}
            }
        }
        for (artist, at, rel, looked_up) in songs {
            let a = &all.artists[artist];
            // What a lookup found for an artist who was two is not for the one written otherwise.
            let other = plain(&a.title) == self.plain && written_apart(&a.title, &at.written);
            let of_artist = (given[artist].clone()).filter(|g| g.from == From::Hand || !other);
            let part = Some(part_of(&a.logical_key));
            let new = || Songs::at(roots, &at.dir, &self.plain);
            let s = self.songs.entry(at.clone()).or_insert_with(new);
            s.releases.extend(rel);
            s.given = looked_up
                .map(|id| Given {
                    id,
                    from: From::Album,
                })
                .or(of_artist);
            s.part.clone_from(&part);
            s.was = part;
        }
        self.stored = all.artists;
    }

    /// Whether the songs under this key part are all others than those an id was looked up for.
    fn left(&self, part: &str) -> bool {
        let mut here = (self.songs.values())
            .filter(|s| s.part.as_deref() == Some(part))
            .peekable();
        here.peek().is_some() && here.all(|s| s.given.is_none())
    }

    /// Whether the songs stored under this key part are of several artists.
    fn was_several(&self, part: &str) -> bool {
        let here = (self.songs.iter()).filter(|(_, s)| s.was.as_deref() == Some(part));
        let whose: HashSet<&Whose> = here.filter_map(|(at, _)| self.whose.get(at)).collect();
        whose.len() > 1
    }

    /// What is stored about these artists and is not right (any more).
    fn fixes(&mut self) -> Vec<(Id, ArtistFix)> {
        let mut out = Vec::new();
        for i in 0..self.stored.len() {
            let a = &self.stored[i];
            let part = a.logical_key.strip_prefix("artist:").unwrap_or_default();
            let id = self
                .parts
                .iter()
                .find(|(_, p)| *p == part)
                .map(|(id, _)| id);
            let who = match (id, self.nobodies.iter().find(|n| n.part == part)) {
                (Some(id), _) => Some(Whose::Id(id.clone())),
                (None, Some(n)) => n.is.map(Whose::Unknown),
                (None, None) => continue, // nobody's now, or under the key of an older engine
            };
            let mbid = match (&a.mbid, id) {
                (Some((_, Some(c))), _) if *c >= 1.0 => a.mbid.clone(),
                (_, Some(id)) if self.sure.contains(id) => Some((id.clone(), None)),
                // No file says so, a lookup did.
                (Some((had, _)), Some(id)) if had == id => a.mbid.clone(),
                (_, Some(id)) => Some((id.clone(), Some(ARTIST_LOOKUP_CONFIDENCE))),
                // An id from a tag no file has any more. One that was looked up is the lookup's.
                (Some((_, None)), None) => None,
                // Nor one that was looked up for songs that are somebody else's by now, all or some.
                (Some((_, Some(c))), None)
                    if *c >= ARTIST_LOOKUP_CONFIDENCE
                        && (self.left(part) || self.was_several(part)) =>
                {
                    None
                }
                (looked, None) => looked.clone(),
            };
            let mut title = None;
            if self.several() && !a.title_locked && plain(&a.title) == self.plain {
                let own = (self.whose.iter()).filter(|(_, w)| Some(*w) == who.as_ref());
                let own: Vec<&str> = own.map(|(at, _)| at.written.as_str()).collect();
                if !own.contains(&a.title.as_str()) {
                    title = most_of(own.into_iter());
                }
            }
            if mbid != a.mbid || title.is_some() {
                let a = &mut self.stored[i];
                a.mbid.clone_from(&mbid);
                if let Some(t) = &title {
                    a.title.clone_from(t);
                }
                out.push((a.id, ArtistFix { mbid, title }));
            }
        }
        out
    }
}

/// The one there are most of, the first by name of several.
fn most_of<'a>(all: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    all.for_each(|w| *count.entry(w).or_default() += 1);
    let most = (count.iter()).max_by_key(|(w, n)| (**n, std::cmp::Reverse(**w)));
    most.map(|(w, _)| (*w).to_owned())
}

/// The artists that songs nobody knows the id of are of: how each is written, and the number of the
/// one for every way.
fn apart<'a>(
    open: &[(&'a Place, &'a Songs)],
    stored: &[Nobody],
) -> (Vec<BTreeSet<String>>, HashMap<&'a str, usize>) {
    let ways: BTreeSet<&str> = open.iter().map(|(at, _)| at.written.as_str()).collect();
    let ways: Vec<&str> = ways.into_iter().collect();
    let number: HashMap<&str, usize> = ways.iter().enumerate().map(|(i, w)| (*w, i)).collect();
    // Which group each way belongs to. There are two or three.
    let mut group: Vec<usize> = (0..ways.len()).collect();
    let join = |group: &mut Vec<usize>, a: usize, b: usize| {
        let (a, b) = (group[a], group[b]);
        for g in group.iter_mut().filter(|g| **g == b) {
            *g = a;
        }
    };
    for a in 0..ways.len() {
        for b in a + 1..ways.len() {
            if group[a] != group[b] && !written_apart(ways[a], ways[b]) {
                join(&mut group, a, b);
            }
        }
    }
    let mut folders: HashMap<&Path, usize> = HashMap::new();
    let mut releases: HashMap<&str, usize> = HashMap::new();
    for (at, s) in open {
        let me = number[at.written.as_str()];
        if let Some(f) = &s.own_folder {
            let other = *folders.entry(f.as_path()).or_insert(me);
            join(&mut group, other, me);
        }
        for r in &s.releases {
            let other = *releases.entry(r.as_str()).or_insert(me);
            join(&mut group, other, me);
        }
    }
    // Who has something of their own: a folder, or an entry apart from that of another already.
    let mut own: BTreeSet<usize> = folders.values().map(|w| group[*w]).collect();
    let entry = |n: &Nobody| (0..ways.len()).find(|w| !written_apart(ways[*w], &n.written));
    let entries: BTreeSet<usize> = (stored.iter())
        .filter_map(|n| Some(group[entry(n)?]))
        .collect();
    if entries.len() > 1 {
        own.extend(entries);
    }
    let several = own.len() > 1;
    let mut numbers: Vec<Option<usize>> = Vec::new();
    let mut out: Vec<BTreeSet<String>> = Vec::new();
    let mut of = HashMap::new();
    for (i, w) in ways.iter().enumerate() {
        let who = (several && own.contains(&group[i])).then_some(group[i]);
        let n = numbers.iter().position(|n| *n == who).unwrap_or_else(|| {
            numbers.push(who);
            out.push(BTreeSet::new());
            out.len() - 1
        });
        out[n].insert((*w).to_owned());
        of.insert(*w, n);
    }
    (out, of)
}

/// A name as everybody of it has it in common. One of signs alone is as it is in keys: nothing.
fn plain(name: &str) -> String {
    one_name(name)
}

/// The folder of the album a folder belongs to: a disc folder is part of the one around it.
fn album_folder(dir: &Path) -> &Path {
    let disc = dir
        .file_name()
        .is_some_and(|n| naming::is_disc_dir(&n.to_string_lossy()));
    dir.parent().filter(|_| disc).unwrap_or(dir)
}

/// The topmost folder called like the artist, and what it has in brackets behind the name. An album
/// called like the artist may have brackets too ("(Deluxe)"): they say nothing about the artist.
fn home(roots: &[PathBuf], dir: &Path, name: &str) -> (Option<PathBuf>, Option<String>) {
    let root = roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.as_os_str().len());
    let Some((mut at, rest)) = root.and_then(|r| Some((r.clone(), dir.strip_prefix(r).ok()?)))
    else {
        return (None, None);
    };
    if name.is_empty() {
        return (None, None);
    }
    for c in rest.components() {
        let Component::Normal(c) = c else { continue };
        at.push(c);
        let raw = c.to_string_lossy();
        let (plain, told) = match raw
            .trim_end()
            .strip_suffix(')')
            .and_then(|r| r.split_once('('))
        {
            Some((plain, told)) => (plain, Some(told)),
            None => (&*raw, None),
        };
        if one_name(&raw) != name && one_name(plain) != name {
            continue;
        }
        let told = told
            .filter(|t| t.chars().any(char::is_alphabetic) && at != album_folder(dir))
            .map(keys::norm);
        return (Some(at), told);
    }
    (None, None)
}

/// A folder that stands for the artist though it is not called quite so: one that begins with the
/// name ("LiSA Japan") and has the album below, or the part before the album of "LiSA - LANDER".
fn own_folder(roots: &[PathBuf], dir: &Path, name: &str) -> Option<PathBuf> {
    let root = roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.as_os_str().len())?;
    if name.is_empty() {
        return None;
    }
    let album = album_folder(dir);
    let mut at = root.clone();
    for c in dir.strip_prefix(root).ok()?.components() {
        let raw = c.as_os_str().to_string_lossy();
        if let Some((before, _)) = raw.split_once(" - ")
            && one_name(before) == name
        {
            return Some(at.join(before.trim()));
        }
        at.push(c);
        if album.starts_with(&at) && at != album && one_name(&raw).starts_with(name) {
            return Some(at);
        }
    }
    None
}

fn written(name: &str) -> String {
    name.trim().nfc().collect()
}

fn releases(t: &MusicTags) -> impl Iterator<Item = String> + use<> {
    [t.mb_album_id.clone(), t.mb_release_group_id.clone()]
        .into_iter()
        .flatten()
}

/// Where the songs with these tags are; `None` when the tags name no artist.
fn place(dir: &Path, t: &MusicTags) -> Option<Place> {
    let full = |s: &&String| !s.trim().is_empty();
    let name = t.album_artist.as_ref().filter(full);
    let name = name.or(t.artist.as_ref().filter(full))?;
    Some(Place {
        dir: dir.to_path_buf(),
        album: super::album_norm(t),
        written: written(name),
        id: artist_id(t, false),
    })
}

/// Reads what the library holds under an artist key. Nothing for a library that is new.
pub(crate) type Look<'a> = &'a dyn Fn(&str) -> Result<Namesakes>;

/// Every name of a run so far.
#[derive(Default)]
pub(crate) struct Names {
    /// By [`plain`].
    all: HashMap<String, Name>,
    /// Folders the library knows songs of: what is read of them now takes their place.
    stored_in: HashMap<PathBuf, Vec<String>>,
    /// The names in the keys of the stored artists, by [`plain`].
    called: HashMap<String, Vec<String>>,
}

impl Names {
    /// The key parts of the artists the library holds (`ItemRepo::artist_parts`).
    pub(super) fn knows(&mut self, parts: &[String]) {
        for p in parts {
            let (name, _) = artist_part(p);
            let all = self.called.entry(plain(name)).or_default();
            if !all.iter().any(|n| n == name) {
                all.push(name.to_owned());
            }
        }
    }

    /// What was stored of these folders gives way to what they hold now.
    fn reread(&mut self, dir: &Path) {
        for name in self.stored_in.remove(dir).unwrap_or_default() {
            let Some(name) = self.all.get_mut(&name) else {
                continue;
            };
            name.songs.retain(|at, _| at.dir != dir);
            name.whose.retain(|at, _| at.dir != dir);
        }
    }

    /// Everybody of the name of `artist`, as the library has them.
    fn load(&self, artist: &str, roots: &[PathBuf], look: Look<'_>) -> Result<Name> {
        let norm = keys::norm(artist);
        let mut name = Name {
            plain: plain(artist),
            norm: norm.clone(),
            ..Name::default()
        };
        if alone(&norm) {
            return Ok(name);
        }
        let key = format!("artist:{norm}");
        let old = keys::legacy_of(&key, || format!("artist:{}", keys::norm(artist)));
        let before = old.as_deref().and_then(|o| o.strip_prefix("artist:"));
        // The name in the key may be written otherwise ("beyonce"): the first that has songs.
        let called = self.called.get(&name.plain).into_iter().flatten();
        let others: Vec<&String> = called
            .filter(|n| **n != norm && Some(n.as_str()) != before)
            .filter(|_| !name.plain.is_empty())
            .collect();
        let mut found = look(&key)?;
        if let Some(old) = old.as_deref().filter(|_| found.artists.is_empty()) {
            found = look(old)?;
        }
        if !others.is_empty() {
            let mut first: Option<(Id, String)> = None;
            let mut of = |f: &Namesakes, n: &str| {
                let living = f.songs.iter().map(|s| f.artists[s.artist].id).min();
                if let Some(id) = living
                    && first.as_ref().is_none_or(|(was, _)| id < *was)
                {
                    first = Some((id, n.to_owned()));
                }
            };
            of(&found, &norm);
            for n in others {
                let mut more = look(&format!("artist:{n}"))?;
                of(&more, n);
                let at = found.artists.len();
                more.songs.iter_mut().for_each(|s| s.artist += at);
                found.artists.append(&mut more.artists);
                found.songs.append(&mut more.songs);
            }
            if let Some((_, n)) = first {
                // Their entries first: the others of the same artist join them.
                let theirs = |key: &str| {
                    let part = key.strip_prefix("artist:").unwrap_or_default();
                    artist_part(part).0 == n
                };
                let mut order: Vec<usize> = (0..found.artists.len()).collect();
                order.sort_by_key(|i| !theirs(&found.artists[*i].logical_key));
                let mut place = vec![0; order.len()];
                for (now, was) in order.iter().enumerate() {
                    place[*was] = now;
                }
                found
                    .songs
                    .iter_mut()
                    .for_each(|s| s.artist = place[s.artist]);
                found.artists = order.iter().map(|i| found.artists[*i].clone()).collect();
                name.norm = n;
            }
        }
        name.load(found, old.as_deref(), roots);
        Ok(name)
    }

    /// Gets to know the files of a step, all of them before the first is filed: what tells where one
    /// belongs may come after it.
    pub(super) fn learn<'f>(
        &mut self,
        files: impl Iterator<Item = (&'f Path, &'f Filed, Option<&'f MusicTags>)> + Clone,
        roots: &[PathBuf],
        look: Look<'_>,
    ) -> Result<()> {
        for (_, filed, _) in files.clone() {
            let group = plain(&filed.artist);
            if self.all.contains_key(&group) {
                continue;
            }
            let name = self.load(&filed.artist, roots, look)?;
            for at in name.songs.keys() {
                let names = self.stored_in.entry(at.dir.clone()).or_default();
                if !names.contains(&group) {
                    names.push(group.clone());
                }
            }
            self.all.insert(group, name);
        }
        // An id that is not from the tags stays with the songs.
        let mut given: HashMap<Place, (Option<Given>, Option<String>)> = HashMap::new();
        let mut seen: HashSet<&Path> = HashSet::new();
        let mut names: HashSet<String> = HashSet::new();
        for (dir, _, _) in files.clone().filter(|f| seen.insert(f.0)) {
            for group in self.stored_in.get(dir).into_iter().flatten() {
                names.insert(group.clone());
                for (at, s) in self.all.get(group).into_iter().flat_map(|n| &n.songs) {
                    if at.dir == dir {
                        given.insert(at.clone(), (s.given.clone(), s.was.clone()));
                    }
                }
            }
            self.reread(dir);
        }
        for (dir, filed, tags) in files {
            let group = plain(&filed.artist);
            if alone(&keys::norm(&filed.artist)) {
                continue;
            }
            let Some(name) = self.all.get_mut(&group) else {
                continue;
            };
            let at = place_of(dir, filed);
            let (given, was) = given.get(&at).cloned().unwrap_or_default();
            let s = name.songs.entry(at).or_insert_with(|| Songs {
                given,
                was,
                ..Songs::at(roots, dir, &group)
            });
            s.releases.extend(tags.into_iter().flat_map(releases));
            names.insert(group);
        }
        for name in names {
            if let Some(name) = self.all.get_mut(&name) {
                name.settle();
                name.claim();
            }
        }
        Ok(())
    }

    /// The artist of a file [`Self::learn`] knows.
    pub(super) fn who(&mut self, dir: &Path, filed: &Filed) -> Who {
        let norm = keys::norm(&filed.artist);
        let nobody_in_particular = alone(&norm);
        let mut who = Who {
            part: norm,
            id: filed.id.clone(),
            title: filed.artist.clone(),
        };
        let Some(name) =
            (self.all.get_mut(&plain(&filed.artist))).filter(|_| !nobody_in_particular)
        else {
            return who;
        };
        let at = place_of(dir, filed);
        // The songs of an album ask one after the other.
        if let Some((part, id)) = name.songs.get(&at).and_then(|s| {
            let part = s.part.clone()?;
            let id = name.parts.iter().find(|(_, p)| **p == part);
            Some((part, id.map(|(id, _)| id.clone())))
        }) {
            (who.part, who.id) = (part, id);
            return who;
        }
        let Some(whose) = name.whose.get(&at).cloned() else {
            return who;
        };
        who.part = name.part(&whose);
        who.id = match whose {
            Whose::Id(id) => Some(id),
            Whose::Unknown(_) => None,
        };
        if let Some(s) = name.songs.get_mut(&at) {
            s.part = Some(who.part.clone());
        }
        who
    }

    /// Entries that turned out to be somebody since the last step, before its songs are stored.
    pub(super) fn found(&mut self) -> Vec<(Id, String)> {
        let mut out = Vec::new();
        for name in self.all.values_mut() {
            let new = &name.found[name.told..];
            out.extend(new.iter().cloned());
            name.told = name.found.len();
        }
        out
    }

    /// See [`Name::fixes`].
    pub(super) fn fixes(&mut self) -> Vec<(Id, ArtistFix)> {
        self.all.values_mut().flat_map(Name::fixes).collect()
    }

    /// Folders with songs that are filed otherwise than all that is known by now says. They were
    /// filed before the other artist of that name was found.
    pub(crate) fn unsettled(&mut self) -> BTreeSet<PathBuf> {
        let mut out = BTreeSet::new();
        for name in self.all.values_mut() {
            if !name.several() && name.unknown.len() < 2 {
                continue;
            }
            let whose: Vec<(Place, Whose)> = (name.whose.iter())
                .map(|(at, w)| (at.clone(), w.clone()))
                .collect();
            for (at, w) in whose {
                let part = name.part(&w);
                if name.songs.get(&at).is_some_and(|s| s.part != Some(part)) {
                    out.insert(at.dir);
                }
            }
        }
        out
    }
}

/// Names that are nobody in particular.
fn alone(norm: &str) -> bool {
    norm.eq_ignore_ascii_case(VARIOUS_ARTISTS) || norm.eq_ignore_ascii_case(UNKNOWN_ARTIST)
}

fn place_of(dir: &Path, f: &Filed) -> Place {
    Place {
        dir: dir.to_path_buf(),
        album: keys::norm(&f.album),
        written: written(&f.artist),
        id: f.id.clone(),
    }
}
