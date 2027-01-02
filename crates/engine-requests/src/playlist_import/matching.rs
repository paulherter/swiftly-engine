//! Which track of the library is the song a file names? The ISRC says it for sure. Without one the artist, the title and the
//! length have to agree, read the way the download check reads them (`crate::song`): guests, remasters, brackets and accents
//! make no other song, a live, instrumental or remixed one is another. A title alone is never enough. What could be it but is
//! not certain is for a person to decide.

use std::collections::{HashMap, HashSet};

use engine_domain::Id;
use engine_domain::playlist_import::{LibrarySong, WantedSong};

use crate::song::{VERSIONS, core, same_length, without_guests, words};

/// Words behind a title that only tell which pressing it is, where a remaster is named as well.
const PRESSING: [&str; 9] = [
    "mono",
    "stereo",
    "digitally",
    "edition",
    "deluxe",
    "anniversary",
    "expanded",
    "mix",
    "th",
];
/// An album whose name holds one of these brings other versions of its songs.
const OTHER_ALBUM: [&str; 12] = [
    "live",
    "unplugged",
    "karaoke",
    "tribute",
    "instrumental",
    "instrumentals",
    "acoustic",
    "akustik",
    "remixes",
    "remixed",
    "covers",
    "lullaby",
];
/// Most suggestions for one song.
const OPTIONS: usize = 4;
/// Further apart than this, two lengths are two recordings.
const FAR_MS: u64 = 20_000;

/// A name as it is compared. A name of signs only ("!!!", "÷") stands for itself.
fn plain(t: &str) -> Vec<String> {
    let w = words(t);
    if w.is_empty() && !t.trim().is_empty() {
        vec![t.trim().to_lowercase()]
    } else {
        w
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Title {
    /// What stands before the first bracket or dash.
    base: Vec<String>,
    /// What stands behind it, without what changes nothing.
    tail: Vec<String>,
    /// The words that make another version of it, sorted.
    version: Vec<String>,
}

fn title_of(title: &str) -> Title {
    let clean = without_guests(title);
    let clean = clean.trim();
    let cut = [" (", " [", " - ", " – ", " — "]
        .iter()
        .filter_map(|m| clean.find(m))
        .min()
        .filter(|at| !words(&clean[..*at]).is_empty())
        .unwrap_or(clean.len());
    let base = plain(&clean[..cut]);
    // `core` never drops the first word, so the tail gets one in front.
    let mut with = vec![String::new()];
    with.extend(words(&clean[cut..]));
    let remaster = with.iter().any(|w| w.starts_with("remaster"));
    let mut tail = core(&with)[1..].to_vec();
    if remaster {
        tail.retain(|w| {
            !PRESSING.contains(&w.as_str()) && !w.starts_with(|c: char| c.is_ascii_digit())
        });
    }
    let mut version: Vec<String> = tail
        .iter()
        .filter(|w| VERSIONS.contains(&w.as_str()))
        .cloned()
        .collect();
    version.sort();
    version.dedup();
    Title {
        base,
        tail,
        version,
    }
}

/// An artist without the "The" in front and the "and" in between.
fn artist_of(t: &str) -> String {
    let mut w = plain(t);
    w.retain(|x| !matches!(x.as_str(), "and" | "und" | "et" | "y"));
    if w.len() > 1 && w[0] == "the" {
        w.remove(0);
    }
    w.join(" ")
}

/// Everybody a text may name: the whole, and its parts. The first part comes first.
fn names_in(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = t.to_lowercase();
    // Where lower case has another length the places would not fit.
    if lower.len() == t.len() {
        let mut from = 0;
        let marks = [
            ";",
            ",",
            " & ",
            " feat. ",
            " feat ",
            " ft. ",
            " ft ",
            " featuring ",
            " with ",
            " x ",
            " and ",
            " und ",
            " / ",
            " (feat. ",
            "/",
        ];
        while from < lower.len() {
            let next = marks
                .iter()
                .filter_map(|m| Some((from + lower[from..].find(m)?, m.len())))
                .min_by_key(|(at, n)| (*at, usize::MAX - n));
            let (end, step) = next.unwrap_or((lower.len(), 0));
            out.push(artist_of(&lower[from..end]));
            if step == 0 {
                break;
            }
            from = end + step;
        }
    }
    out.retain(|a| !a.is_empty());
    out
}

fn is_nobody(artist: &str) -> bool {
    matches!(
        artist_of(artist).as_str(),
        "" | "various artists"
            | "various"
            | "va"
            | "verschiedene interpreten"
            | "diverse"
            | "unknown artist"
            | "unbekannter interpret"
    )
}

/// The names of one side, read once.
#[derive(Debug, Clone, Default)]
struct People {
    /// Names that are surely whole ones.
    whole: Vec<String>,
    /// The first part of a text that may name more than one.
    first: Option<String>,
    parts: Vec<String>,
}

impl People {
    fn of(texts: &[&str], apart: &[String]) -> Self {
        let mut p = People::default();
        for t in texts.iter().filter(|t| !is_nobody(t)) {
            p.whole.push(artist_of(t));
            let l = names_in(t);
            p.first = p.first.or_else(|| l.first().cloned());
            p.parts.extend(l);
        }
        p.whole
            .extend(apart.iter().map(|a| artist_of(a)).filter(|a| !a.is_empty()));
        p
    }
    fn nobody(&self) -> bool {
        self.whole.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Same,
    /// A part of one name is the other: a guest, or only a word of a band's name.
    Perhaps,
    Nobody,
    Other,
}

fn who(want: &People, have: &People) -> Who {
    if want.nobody() || have.nobody() {
        return Who::Nobody;
    }
    if want.whole.iter().any(|w| have.whole.contains(w))
        || (want.first.is_some() && want.first == have.first)
    {
        return Who::Same;
    }
    let part = |a: &People, b: &People| a.whole.iter().any(|w| b.parts.contains(w));
    if part(want, have) || part(have, want) {
        return Who::Perhaps;
    }
    Who::Other
}

/// A name as the file has it against one of the library or of MusicBrainz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// Less is better.
    Sure(u8),
    Unsure(u8),
    No,
}

struct Side<'a> {
    title: &'a Title,
    people: &'a People,
    album: &'a [String],
    length: Option<u64>,
}

fn is_other_album(album: &[String]) -> bool {
    album.iter().any(|w| OTHER_ALBUM.contains(&w.as_str()))
}

fn fit(want: &Side<'_>, have: &Side<'_>) -> Fit {
    if want.title.base != have.title.base {
        return Fit::No;
    }
    let same_album = !want.album.is_empty() && want.album == have.album;
    let who = who(want.people, have.people);
    let apart = match (want.length, have.length) {
        (Some(a), Some(b)) => Some(a.abs_diff(b)),
        _ => None,
    };
    // Close enough to be one recording; `None`: nobody knows.
    let near = match (want.length, have.length) {
        (Some(w), Some(h)) => Some(same_length(h, w).is_ok()),
        _ => None,
    };
    let far = apart.is_some_and(|a| a > FAR_MS);
    if who == Who::Other || far {
        return Fit::No;
    }
    if want.title.version != have.title.version {
        // "Song - Live" against "Song" of a live album: the album says what the title leaves out.
        let (version, album) = match (&want.title.version, &have.title.version) {
            (v, none) if none.is_empty() => (v, have.album),
            (none, v) if none.is_empty() => (v, want.album),
            _ => return Fit::No,
        };
        let named = version.iter().all(|w| album.contains(w));
        return if named && near == Some(true) && who == Who::Same {
            Fit::Unsure(3)
        } else {
            Fit::No
        };
    }
    if who == Who::Nobody {
        // Title and length of a song without an artist: only to be suggested.
        return if near == Some(true)
            && apart.is_some_and(|a| a <= 2_000)
            && want.title == have.title
        {
            Fit::Unsure(4)
        } else {
            Fit::No
        };
    }
    if want.title.tail != have.title.tail {
        return if near == Some(false) {
            Fit::No
        } else {
            Fit::Unsure(2)
        };
    }
    if near == Some(false) {
        return Fit::Unsure(1);
    }
    let another =
        want.title.version.is_empty() && is_other_album(want.album) != is_other_album(have.album);
    if another && !same_album {
        return Fit::Unsure(3);
    }
    if who == Who::Perhaps && !same_album {
        return Fit::Unsure(1);
    }
    Fit::Sure(match (same_album, apart) {
        (true, _) => 0,
        (_, Some(a)) if a <= 2_000 => 1,
        (_, Some(_)) => 2,
        _ => 3,
    })
}

struct Known {
    title: Title,
    people: People,
    album: Vec<String>,
}

/// What a song of the file is in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Sure(usize),
    /// Could be one of these, the likeliest first. `bool`: the artist agrees, so the first one is worth a suggestion.
    Unsure(Vec<usize>, bool),
    No,
}

/// The library, ready to be asked for many songs.
pub struct Shelf {
    songs: Vec<LibrarySong>,
    known: Vec<Known>,
    by_isrc: HashMap<String, Vec<usize>>,
    by_recording: HashMap<String, Vec<usize>>,
    by_title: HashMap<Vec<String>, Vec<usize>>,
}

impl Shelf {
    pub fn new(songs: Vec<LibrarySong>) -> Self {
        let mut s = Shelf {
            known: Vec::with_capacity(songs.len()),
            by_isrc: HashMap::new(),
            by_recording: HashMap::new(),
            by_title: HashMap::with_capacity(songs.len()),
            songs: Vec::new(),
        };
        for (i, l) in songs.iter().enumerate() {
            if let Some(c) = &l.isrc {
                s.by_isrc.entry(c.clone()).or_default().push(i);
            }
            if let Some(r) = &l.recording {
                s.by_recording
                    .entry(r.to_ascii_lowercase())
                    .or_default()
                    .push(i);
            }
            let title = title_of(&l.title);
            s.by_title.entry(title.base.clone()).or_default().push(i);
            // The artist of the album counts where the track names nobody, and beside it: a guest may stand in front.
            s.known.push(Known {
                title,
                people: People::of(&[&l.artist, &l.album_artist], &[]),
                album: album_of(&l.album),
            });
        }
        s.songs = songs;
        s
    }

    pub fn song(&self, i: usize) -> &LibrarySong {
        &self.songs[i]
    }

    /// The tracks `find` may answer with for these songs: who may not see them all filters by this.
    pub fn in_question(&self, wanted: &[WantedSong], recordings: &[&str]) -> Vec<Id> {
        let mut out = HashSet::new();
        for r in recordings {
            let l = self.by_recording.get(&r.to_ascii_lowercase());
            out.extend(l.into_iter().flatten().map(|i| self.songs[*i].id));
        }
        for w in wanted {
            let t = title_of(&w.title);
            let codes = w.isrc.as_ref().and_then(|c| self.by_isrc.get(c));
            let all = self.by_title.get(&t.base).into_iter().chain(codes);
            out.extend(all.flatten().map(|i| self.songs[*i].id));
        }
        out.into_iter().collect()
    }

    /// `seen`: the track is there for this person. `recording`: the number the song has at MusicBrainz, where it is known.
    pub fn find(
        &self,
        w: &WantedSong,
        recording: Option<&str>,
        seen: &dyn Fn(Id) -> bool,
    ) -> Found {
        let title = title_of(&w.title);
        let people = People::of(&[&w.artist], &w.artists);
        let album = album_of(&w.album);
        let want = Side {
            title: &title,
            people: &people,
            album: &album,
            length: w.duration_ms,
        };
        let here = |l: Option<&Vec<usize>>| -> Vec<usize> {
            l.into_iter()
                .flatten()
                .copied()
                .filter(|i| seen(self.songs[*i].id))
                .collect()
        };
        let off = |i: usize| match (w.duration_ms, self.songs[i].duration_ms) {
            (Some(a), Some(b)) => a.abs_diff(b),
            _ => u64::MAX,
        };
        let numbers = [
            here(w.isrc.as_ref().and_then(|c| self.by_isrc.get(c))),
            here(recording.and_then(|r| self.by_recording.get(&r.to_ascii_lowercase()))),
        ];
        for mut l in numbers {
            l.sort_by_key(|i| (self.known[*i].album != album, off(*i), *i));
            if let Some(i) = l.first() {
                return Found::Sure(*i);
            }
        }
        let mut sure = Vec::new();
        let mut unsure = Vec::new();
        for i in here(self.by_title.get(&title.base)) {
            let k = &self.known[i];
            let have = Side {
                title: &k.title,
                people: &k.people,
                album: &k.album,
                length: self.songs[i].duration_ms,
            };
            match fit(&want, &have) {
                Fit::Sure(n) => sure.push((n, off(i), i)),
                Fit::Unsure(n) => unsure.push((n, off(i), i)),
                Fit::No => {}
            }
        }
        sure.sort_unstable();
        unsure.sort_unstable();
        let Some(&(rank, _, best)) = sure.first() else {
            if unsure.is_empty() {
                return Found::No;
            }
            let named = unsure[0].0 < 4;
            return Found::Unsure(
                unsure.into_iter().map(|u| u.2).take(OPTIONS).collect(),
                named,
            );
        };
        // Two artists of one name: the album tells them apart, or how the name is written. Else a person does.
        let namesake = |i: usize| {
            let (a, b) = (&self.songs[best], &self.songs[i]);
            a.artist_item.is_some()
                && b.artist_item.is_some()
                && a.artist_item != b.artist_item
                && artist_of(&a.album_artist) == artist_of(&b.album_artist)
        };
        if rank > 0 && sure.iter().any(|s| namesake(s.2)) {
            let written = |i: usize| {
                let n = &self.songs[i].album_artist;
                *n == w.artist || w.artists.contains(n)
            };
            let exact: Vec<usize> = sure.iter().map(|s| s.2).filter(|i| written(*i)).collect();
            let first = exact.first().copied();
            let one = first.is_some_and(|f| {
                exact
                    .iter()
                    .all(|i| self.songs[*i].artist_item == self.songs[f].artist_item)
            });
            return match first {
                Some(f) if one && exact.len() < sure.len() => Found::Sure(f),
                _ => Found::Unsure(sure.into_iter().map(|s| s.2).take(OPTIONS).collect(), true),
            };
        }
        Found::Sure(best)
    }
}

/// An album without what only tells which pressing it is.
fn album_of(t: &str) -> Vec<String> {
    let t = title_of(t);
    let more = t
        .tail
        .into_iter()
        .filter(|w| !PRESSING.contains(&w.as_str()));
    t.base.into_iter().chain(more).collect()
}

/// Is what MusicBrainz names this song for sure? Less is better.
pub fn same_song(
    w: &WantedSong,
    title: &str,
    artist: &str,
    album: &str,
    length: Option<u64>,
) -> Option<u8> {
    let (wt, ht) = (title_of(&w.title), title_of(title));
    let (wp, hp) = (
        People::of(&[&w.artist], &w.artists),
        People::of(&[artist], &[]),
    );
    let (wa, ha) = (album_of(&w.album), album_of(album));
    let want = Side {
        title: &wt,
        people: &wp,
        album: &wa,
        length: w.duration_ms,
    };
    let have = Side {
        title: &ht,
        people: &hp,
        album: &ha,
        length,
    };
    match fit(&want, &have) {
        Fit::Sure(n) => Some(n),
        _ => None,
    }
}

/// The name of a song over more than one file: the same song of a later export has the same.
pub fn key(w: &WantedSong) -> String {
    let t = title_of(&w.title);
    let who = w
        .artists
        .first()
        .map_or_else(|| artist_of(&w.artist), |a| artist_of(a));
    format!("{}|{}|{}", t.base.join(" "), t.tail.join(" "), who)
}

#[cfg(test)]
#[path = "matching_tests.rs"]
mod tests;
