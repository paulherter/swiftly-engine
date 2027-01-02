//! Which songs sound alike. A background job describes every song with a short row of numbers
//! (`engine_ffmpeg::soundprint`, migration 0076); here they are made comparable, kept small in
//! memory and joined with artist, genre and year. Pure: no file, no database, no outside service.

use std::collections::{HashMap, HashSet};

use crate::loudness::RETRY_MS;
use crate::{Id, Result};

/// Numbers per song.
pub const DIMS: usize = 42;
/// Changes when the numbers mean something else; songs described before are described again.
pub const VERSION: i64 = 1;
/// A song that could not be described is tried again after this long.
pub const SOUND_RETRY_MS: i64 = RETRY_MS;
/// Genres kept per song.
pub const GENRES: usize = 3;

pub type Sound = [f32; DIMS];

/// First number, how many, and how much the group counts: timbre, how the timbre moves,
/// texture, rhythm, tonality, energy.
const GROUPS: [(usize, usize, f32); 6] = [
    (0, 12, 0.35),
    (12, 12, 0.15),
    (24, 4, 0.10),
    (28, 6, 0.22),
    (34, 5, 0.05),
    (39, 3, 0.13),
];
/// One number more than this many spreads from the middle counts as this many.
const FAR: f32 = 3.0;
/// Steps of the stored bytes per unit of distance.
const STEPS: f32 = 200.0;
/// What songs usually measure (middle, spread): a library of a few songs says too little about it.
const USUAL: [(f32, f32); DIMS] = [
    (7.0, 3.5),
    (-0.6, 3.0),
    (-0.6, 1.7),
    (-0.9, 1.6),
    (-1.2, 1.4),
    (-0.9, 1.1),
    (-0.6, 1.1),
    (-0.5, 0.9),
    (-0.5, 0.8),
    (-0.4, 0.7),
    (-0.2, 0.6),
    (-0.2, 0.5),
    (1.6, 0.7),
    (1.3, 0.6),
    (1.0, 0.6),
    (1.1, 0.5),
    (0.7, 0.3),
    (0.7, 0.3),
    (0.7, 0.3),
    (0.6, 0.3),
    (0.6, 0.3),
    (0.7, 0.4),
    (0.7, 0.4),
    (0.7, 0.4),
    (9.4, 1.2),
    (0.7, 0.7),
    (-4.2, 2.0),
    (0.8, 0.6),
    (0.4, 0.3),
    (0.0, 0.4),
    (0.0, 0.3),
    (3.3, 1.4),
    (1.4, 1.1),
    (1.2, 1.0),
    (0.3, 0.4),
    (0.1, 0.5),
    (0.0, 0.1),
    (0.4, 0.2),
    (0.13, 0.05),
    (-17.0, 4.6),
    (4.2, 3.0),
    (0.23, 0.3),
];
/// The usual values weigh as much as this many songs.
const USUAL_WEIGHT: f64 = 30.0;
/// Squared distance at which two songs have nothing to do with each other (two songs picked
/// blindly lie at about 2).
const STRANGERS: f32 = 1.4;
/// Below this a song of the same name by the same artist is the same recording in another file. The
/// sound alone does not tell: an album of rain is fifty songs that are hardly to be told apart.
const COPY: f32 = 0.1;
/// So many songs of one artist stand in front in a list of similar songs.
const PER_ARTIST: usize = 3;
/// Most seed songs compared with the library for one answer.
const SEEDS_MAX: usize = 8;

/// A song as the database holds it.
#[derive(Debug, Clone)]
pub struct SoundRow {
    pub track: Id,
    pub album: Option<Id>,
    pub artist: Option<Id>,
    /// A number that stands for the title (see [`title_number`]).
    pub title: u32,
    pub year: Option<i32>,
    /// Numbers that stand for genre names (0 = none), the same number for the same name.
    pub genres: [u16; GENRES],
    /// `None` until the job described it.
    pub sound: Option<Sound>,
}

/// The same number for the same title, however it is written.
pub fn title_number(title: &str) -> u32 {
    let name = crate::fold_name(title);
    // FNV-1a
    name.bytes().fold(0x811C_9DC5, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// A song that waits for the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundTodo {
    pub file: Id,
    pub duration_ms: Option<i64>,
}

/// What the job has done and what waits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SoundCounts {
    pub described: u32,
    pub waiting: u32,
}

pub trait SoundRepo: Send + Sync {
    /// Files of songs without a description (or a failed one older than [`SOUND_RETRY_MS`]).
    fn todo(&self, now: i64, limit: u32) -> Result<Vec<SoundTodo>>;
    fn save(&self, file: Id, sound: Option<&Sound>, now: i64) -> Result<()>;
    fn counts(&self, now: i64) -> Result<SoundCounts>;
    /// Every present song.
    fn songs(&self) -> Result<Vec<SoundRow>>;
    /// Changes when a song or a description came or went.
    fn stamp(&self) -> Result<(i64, i64, i64)>;
}

/// One pass of the job. `describe` returns `None` when the song could not be described; `go` is
/// asked before every song and after a failed one, so that a run cut short is not a failed song.
pub fn run_batch(
    repo: &dyn SoundRepo,
    now: i64,
    songs: &[SoundTodo],
    go: &dyn Fn() -> bool,
    describe: &mut dyn FnMut(SoundTodo) -> Option<Sound>,
) -> Result<u32> {
    let mut done = 0;
    for s in songs {
        if !go() {
            break;
        }
        let sound = describe(*s);
        if sound.is_none() && !go() {
            break;
        }
        repo.save(s.file, sound.as_ref(), now)?;
        done += 1;
    }
    Ok(done)
}

/// A comparable row of numbers, one byte each.
type Small = [i8; DIMS];

fn apart(a: &Small, b: &Small) -> f32 {
    let sum: i32 = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            let d = i32::from(*x) - i32::from(*y);
            d * d
        })
        .sum();
    sum as f32 / (STEPS * STEPS)
}

/// 1 for the same sound, 0 for strangers, down to -0.5 for opposites.
fn alike(distance: f32) -> f32 {
    (1.0 - distance / STRANGERS).clamp(-0.5, 1.0)
}

/// Albums or artists with the middle of their songs.
#[derive(Debug, Default)]
struct Group {
    ids: Vec<Id>,
    at: HashMap<Id, u32>,
    sounds: Vec<Option<Small>>,
}

impl Group {
    fn number(&mut self, id: Id) -> u32 {
        let next = self.ids.len() as u32;
        let n = *self.at.entry(id).or_insert(next);
        if n == next {
            self.ids.push(id);
        }
        n
    }

    fn near(&self, id: Id, n: usize) -> Vec<Id> {
        let Some(me) = self.at.get(&id) else {
            return Vec::new();
        };
        let Some(own) = self.sounds[*me as usize] else {
            return Vec::new();
        };
        let all = self.sounds.iter().enumerate().filter_map(|(i, s)| {
            let d = apart(&own, s.as_ref()?);
            (i as u32 != *me && d < STRANGERS).then_some((d, self.ids[i]))
        });
        first(all.collect(), n).into_iter().map(|x| x.1).collect()
    }
}

/// The `n` smallest, in order.
fn first(mut all: Vec<(f32, Id)>, n: usize) -> Vec<(f32, Id)> {
    let order = |a: &(f32, Id), b: &(f32, Id)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
    if n == 0 {
        return Vec::new();
    }
    if all.len() > n {
        all.select_nth_unstable_by(n - 1, order);
        all.truncate(n);
    }
    all.sort_unstable_by(order);
    all
}

const NONE: u32 = u32::MAX;

/// Every song of the library in memory (about 80 bytes each), ready to be compared.
#[derive(Debug, Default)]
pub struct SoundIndex {
    /// Sorted.
    tracks: Vec<Id>,
    sounds: Vec<Option<Small>>,
    album: Vec<u32>,
    artist: Vec<u32>,
    title: Vec<u32>,
    year: Vec<i16>,
    genres: Vec<[u16; GENRES]>,
    albums: Group,
    artists: Group,
    described: usize,
}

/// Where a shortlist starts from.
#[derive(Debug, Default)]
pub struct Near<'a> {
    pub seeds: &'a [Id],
    /// Artists near the seed's: 0..1.
    pub related: Option<&'a HashMap<Id, f32>>,
    /// Songs heard together with the seed: 0..1.
    pub together: Option<&'a HashMap<Id, f32>>,
    pub exclude: Option<&'a HashSet<Id>>,
}

impl SoundIndex {
    pub fn build(mut rows: Vec<SoundRow>) -> Self {
        // Of two files of one song the one that was described.
        rows.sort_unstable_by_key(|r| (r.track, r.sound.is_none()));
        rows.dedup_by_key(|r| r.track);
        let scale = scale_of(rows.iter().filter_map(|r| r.sound.as_ref()));
        let mut out = SoundIndex::default();
        let mut sums: [Vec<([f32; DIMS], u32)>; 2] = [Vec::new(), Vec::new()];
        for r in &rows {
            let fitted = r.sound.as_ref().map(|s| fit(s, &scale));
            let mut member = |g: usize, group: &mut Group, id: Option<Id>| {
                let Some(id) = id else { return NONE };
                let n = group.number(id);
                let sums = &mut sums[g];
                sums.resize(group.ids.len(), ([0.0; DIMS], 0));
                if let Some(f) = &fitted {
                    let (sum, count) = &mut sums[n as usize];
                    sum.iter_mut().zip(f).for_each(|(s, x)| *s += x);
                    *count += 1;
                }
                n
            };
            let album = member(0, &mut out.albums, r.album);
            let artist = member(1, &mut out.artists, r.artist);
            out.album.push(album);
            out.artist.push(artist);
            out.title.push(r.title);
            out.tracks.push(r.track);
            out.sounds.push(fitted.as_ref().map(small));
            let year = r.year.and_then(|y| i16::try_from(y).ok()).unwrap_or(0);
            out.year.push(year);
            out.genres.push(r.genres);
            out.described += usize::from(fitted.is_some());
        }
        for (group, sums) in [&mut out.albums, &mut out.artists].into_iter().zip(sums) {
            group.sounds = sums
                .into_iter()
                .map(|(sum, n)| (n > 0).then(|| small(&sum.map(|s| s / n as f32))))
                .collect();
        }
        out
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Songs the job has described.
    pub fn described(&self) -> usize {
        self.described
    }

    fn at(&self, track: Id) -> Option<usize> {
        self.tracks.binary_search(&track).ok()
    }

    /// The year of a song (its album's when it has none).
    pub fn year(&self, track: Id) -> Option<i32> {
        let y = self.year[self.at(track)?];
        (y > 0).then_some(i32::from(y))
    }

    /// Up to [`SEEDS_MAX`] of the seeds, spread over all of them.
    fn seeds(&self, seeds: &[Id]) -> Vec<Small> {
        let known: Vec<Small> = seeds
            .iter()
            .filter_map(|s| self.sounds[self.at(*s)?])
            .collect();
        let step = known.len().div_ceil(SEEDS_MAX).max(1);
        known.into_iter().step_by(step).collect()
    }

    /// How alike every one of `tracks` is to the closest of the seeds: 1 the same, 0 strangers.
    /// What was not described is left out.
    pub fn likeness(&self, seeds: &[Id], tracks: impl Iterator<Item = Id>) -> HashMap<Id, f32> {
        let seeds = self.seeds(seeds);
        if seeds.is_empty() {
            return HashMap::new();
        }
        tracks
            .filter_map(|t| {
                let s = self.sounds[self.at(t)?]?;
                Some((t, alike(closest(&seeds, &s))))
            })
            .collect()
    }

    /// Other files of the very recording of a seed (the same song on a compilation).
    pub fn copies(&self, seeds: &[Id], tracks: impl Iterator<Item = Id>) -> HashSet<Id> {
        let at: Vec<usize> = seeds.iter().filter_map(|s| self.at(*s)).collect();
        if at.is_empty() || at.len() > SEEDS_MAX {
            return HashSet::new();
        }
        tracks
            .filter(|t| {
                let Some(i) = self.at(*t) else { return false };
                !at.contains(&i)
                    && self.sounds[i].is_some_and(|s| {
                        at.iter().any(|a| {
                            self.title[*a] == self.title[i]
                                && self.artist[*a] == self.artist[i]
                                && self.sounds[*a].is_some_and(|o| apart(&o, &s) < COPY)
                        })
                    })
            })
            .collect()
    }

    /// The `n` songs that fit the seeds best by sound, genre, year and artist, at most `per_artist`
    /// of one artist: the only ones the person's own ranking has to look at.
    pub fn shortlist(&self, near: &Near<'_>, n: usize, per_artist: usize) -> Vec<Id> {
        let at: Vec<usize> = near.seeds.iter().filter_map(|s| self.at(*s)).collect();
        let sounds = self.seeds(near.seeds);
        let own: HashSet<u32> = at.iter().map(|i| self.artist[*i]).collect();
        let genres: HashSet<u16> = at
            .iter()
            .flat_map(|i| self.genres[*i])
            .filter(|g| *g != 0)
            .collect();
        let years: Vec<i32> = at
            .iter()
            .map(|i| i32::from(self.year[*i]))
            .filter(|y| *y > 0)
            .collect();
        let year = (!years.is_empty()).then(|| years.iter().sum::<i32>() / years.len() as i32);
        let mut lift = vec![0.0f32; self.artists.ids.len()];
        for (a, w) in near.related.into_iter().flatten() {
            if let Some(i) = self.artists.at.get(a) {
                lift[*i as usize] = 2.5 * w;
            }
        }
        for a in own.iter().filter(|a| **a != NONE) {
            lift[*a as usize] = 3.0;
        }
        let mut all: Vec<(f32, u32)> = Vec::with_capacity(self.tracks.len());
        for i in 0..self.tracks.len() {
            let mut s = match (&self.sounds[i], sounds.is_empty()) {
                (Some(x), false) => 3.5 * alike(closest(&sounds, x)),
                _ => 0.0,
            };
            if !genres.is_empty() {
                let mine = self.genres[i].iter().filter(|g| **g != 0);
                let (count, shared) = mine.fold((0, 0), |(c, s), g| {
                    (c + 1, s + usize::from(genres.contains(g)))
                });
                s += 2.5 * shared as f32 / genres.len().max(count) as f32;
            }
            if let Some(y) = year.filter(|_| self.year[i] > 0) {
                s += match (i32::from(self.year[i]) - y).abs() {
                    0..=5 => 1.0,
                    6..=10 => 0.5,
                    _ => 0.0,
                };
            }
            s += lift.get(self.artist[i] as usize).copied().unwrap_or(0.0);
            all.push((-s, i as u32));
        }
        for (t, w) in near.together.into_iter().flatten() {
            if let Some(i) = self.at(*t) {
                all[i].0 -= 2.0 * w;
            }
        }
        // The artist cap throws many away, so more than `n` are put in order.
        let order = |a: &(f32, u32), b: &(f32, u32)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
        let mut sorted = 0;
        let mut out = Vec::with_capacity(n);
        let mut per: HashMap<u32, usize> = HashMap::new();
        while out.len() < n && sorted < all.len() {
            let to = (sorted + n * 2).min(all.len());
            let rest = &mut all[sorted..];
            if to - sorted < rest.len() {
                rest.select_nth_unstable_by(to - sorted, order);
            }
            all[sorted..to].sort_unstable_by(order);
            for (_, i) in &all[sorted..to] {
                let i = *i as usize;
                if out.len() == n {
                    break;
                }
                if near.exclude.is_some_and(|e| e.contains(&self.tracks[i])) {
                    continue;
                }
                let artist = self.artist[i];
                if artist != NONE {
                    let k = per.entry(artist).or_insert(0);
                    if *k == per_artist {
                        continue;
                    }
                    *k += 1;
                }
                out.push(self.tracks[i]);
            }
            sorted = to;
        }
        out
    }

    /// Songs that sound like `track`, the closest first.
    pub fn near_track(&self, track: Id, n: usize) -> Vec<Id> {
        let Some(own) = self.at(track).and_then(|i| self.sounds[i]) else {
            return Vec::new();
        };
        let all = self.sounds.iter().zip(&self.tracks).filter_map(|(s, id)| {
            let d = apart(&own, s.as_ref()?);
            (*id != track && d < STRANGERS).then_some((d, *id))
        });
        let some = first(all.collect(), n * 4).into_iter().map(|x| x.1);
        let mut out = self.mixed(some.collect());
        out.truncate(n);
        out
    }

    /// The same songs, but only the first [`PER_ARTIST`] of an artist keep their place; the others
    /// go to the end.
    pub fn mixed(&self, songs: Vec<Id>) -> Vec<Id> {
        let mut per: HashMap<u32, usize> = HashMap::new();
        let (mut out, late): (Vec<Id>, Vec<Id>) = songs.into_iter().partition(|t| {
            let artist = self.at(*t).map_or(NONE, |i| self.artist[i]);
            let n = per.entry(artist).or_insert(0);
            *n += 1;
            artist == NONE || *n <= PER_ARTIST
        });
        out.extend(late);
        out
    }

    /// Albums whose songs sound like those of `album`.
    pub fn near_album(&self, album: Id, n: usize) -> Vec<Id> {
        self.albums.near(album, n)
    }

    /// Artists whose songs sound like those of `artist`.
    pub fn near_artist(&self, artist: Id, n: usize) -> Vec<Id> {
        self.artists.near(artist, n)
    }
}

fn closest(seeds: &[Small], s: &Small) -> f32 {
    seeds.iter().map(|o| apart(o, s)).fold(f32::MAX, f32::min)
}

/// Middle and factor of every number, from the songs of this library.
fn scale_of<'a>(sounds: impl Iterator<Item = &'a Sound>) -> [(f32, f32); DIMS] {
    let mut n = USUAL_WEIGHT;
    let mut sum: [f64; DIMS] = USUAL.map(|(m, _)| f64::from(m) * USUAL_WEIGHT);
    let mut squares: [f64; DIMS] =
        USUAL.map(|(m, s)| (f64::from(m).powi(2) + f64::from(s).powi(2)) * USUAL_WEIGHT);
    for v in sounds {
        n += 1.0;
        for (d, x) in v.iter().enumerate() {
            sum[d] += f64::from(*x);
            squares[d] += f64::from(*x).powi(2);
        }
    }
    let mut out = [(0.0, 0.0); DIMS];
    for (from, len, weight) in GROUPS {
        for d in from..from + len {
            let middle = sum[d] / n;
            let spread = (squares[d] / n - middle * middle).max(1e-8).sqrt();
            let count = f64::from(weight) / len as f64;
            out[d] = (middle as f32, (count.sqrt() / spread) as f32);
        }
    }
    out
}

/// The numbers around zero, each as wide as it counts.
fn fit(s: &Sound, scale: &[(f32, f32); DIMS]) -> [f32; DIMS] {
    let mut out = [0.0; DIMS];
    for (from, len, weight) in GROUPS {
        let far = FAR * (weight / len as f32).sqrt();
        for d in from..from + len {
            out[d] = ((s[d] - scale[d].0) * scale[d].1).clamp(-far, far);
        }
    }
    out
}

fn small(v: &[f32; DIMS]) -> Small {
    v.map(|x| (x * STEPS).round().clamp(-127.0, 127.0) as i8)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::cell::Cell;
    use std::sync::Mutex;

    fn id(n: u32) -> Id {
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(&n.to_be_bytes());
        Id::from_bytes(b)
    }

    /// A song that lies `off` spreads beside the middle in every number.
    fn song(n: u32, artist: u32, off: f32) -> SoundRow {
        SoundRow {
            track: id(n),
            album: Some(id(10_000 + artist)),
            artist: Some(id(20_000 + artist)),
            title: 1,
            year: None,
            genres: [0; GENRES],
            sound: Some(std::array::from_fn(|d| USUAL[d].0 + off * USUAL[d].1)),
        }
    }

    #[test]
    fn what_sounds_alike_stands_first_for_songs_albums_and_artists() {
        let i = SoundIndex::build(vec![
            song(1, 1, 1.0),
            song(2, 2, 0.9),
            song(3, 3, 0.5),
            song(4, 4, -1.5),
        ]);
        assert_eq!(
            i.near_track(id(1), 5),
            [id(2), id(3)],
            "the opposite is not near"
        );
        assert_eq!(i.near_album(id(10_001), 1), [id(10_002)]);
        assert_eq!(i.near_artist(id(20_001), 1), [id(20_002)]);
        assert!(i.near_track(id(99), 5).is_empty());
        let l = i.likeness(&[id(1)], [id(2), id(4), id(99)].into_iter());
        assert!(l[&id(2)] > 0.9 && l[&id(4)] < 0.0 && l.len() == 2, "{l:?}");
    }

    #[test]
    fn a_song_nobody_described_yet_is_still_on_the_shortlist() {
        let mut rows = vec![song(1, 1, 1.0), song(2, 2, 0.9), song(3, 3, -1.5)];
        rows[0].genres = [7, 0, 0];
        rows.push(SoundRow {
            sound: None,
            genres: [7, 0, 0],
            ..song(4, 4, 0.0)
        });
        let i = SoundIndex::build(rows);
        assert_eq!((i.len(), i.described()), (4, 3));
        let near = Near {
            seeds: &[id(1)],
            ..Near::default()
        };
        assert_eq!(i.shortlist(&near, 3, 9), [id(1), id(2), id(4)]);
        let ex = HashSet::from([id(2)]);
        let near = Near {
            exclude: Some(&ex),
            ..near
        };
        assert_eq!(i.shortlist(&near, 3, 9), [id(1), id(4), id(3)]);
    }

    #[test]
    fn the_shortlist_takes_only_so_many_of_one_artist() {
        let rows = (0..50).map(|n| song(n, n / 25, 0.01 * n as f32)).collect();
        let i = SoundIndex::build(rows);
        let near = Near {
            seeds: &[id(0)],
            ..Near::default()
        };
        assert_eq!(i.shortlist(&near, 40, 4).len(), 8);
    }

    #[test]
    fn similar_songs_are_not_all_by_one_artist() {
        let mut rows: Vec<SoundRow> = (0..12).map(|n| song(n, 1, 1.0)).collect();
        rows.extend((20..24).map(|n| song(n, n, 0.5)));
        let i = SoundIndex::build(rows);
        let got = i.near_track(id(0), 7);
        assert_eq!(got.iter().filter(|t| **t < id(20)).count(), 3, "{got:?}");
    }

    #[test]
    fn the_same_recording_on_another_album_is_a_copy() {
        let mut twin = song(2, 1, 1.0);
        twin.album = Some(id(7));
        let i = SoundIndex::build(vec![
            song(1, 1, 1.0),
            twin,
            song(3, 2, 1.0),
            song(4, 1, 0.5),
            SoundRow {
                title: 2,
                ..song(5, 1, 1.0)
            },
        ]);
        let all = [id(1), id(2), id(3), id(4), id(5)];
        assert_eq!(i.copies(&[id(1)], all.into_iter()), HashSet::from([id(2)]));
    }

    struct Fake(Mutex<Vec<(Id, bool)>>);
    impl SoundRepo for Fake {
        fn todo(&self, _: i64, _: u32) -> Result<Vec<SoundTodo>> {
            Ok(Vec::new())
        }
        fn save(&self, f: Id, s: Option<&Sound>, _: i64) -> Result<()> {
            self.0.lock().unwrap().push((f, s.is_some()));
            Ok(())
        }
        fn counts(&self, _: i64) -> Result<SoundCounts> {
            Ok(SoundCounts::default())
        }
        fn songs(&self) -> Result<Vec<SoundRow>> {
            Ok(Vec::new())
        }
        fn stamp(&self) -> Result<(i64, i64, i64)> {
            Ok((0, 0, 0))
        }
    }

    #[test]
    fn a_pass_that_is_cut_short_keeps_what_it_has_and_marks_nothing_as_failed() {
        let todo: Vec<SoundTodo> = (1..=3)
            .map(|n| SoundTodo {
                file: id(n),
                duration_ms: None,
            })
            .collect();
        let repo = Fake(Mutex::default());
        // Somebody presses play during the second song.
        let asked = Cell::new(0);
        let go = || {
            asked.set(asked.get() + 1);
            asked.get() <= 2
        };
        let n = run_batch(&repo, 1, &todo, &go, &mut |s| {
            (s.file == id(1)).then_some([0.0; DIMS])
        });
        assert_eq!(n.unwrap(), 1);
        assert_eq!(*repo.0.lock().unwrap(), [(id(1), true)]);
        // A song that fails while nobody plays is marked, the next one goes on.
        let n = run_batch(&repo, 1, &todo, &|| true, &mut |_| None);
        assert_eq!(n.unwrap(), 3);
    }
}
