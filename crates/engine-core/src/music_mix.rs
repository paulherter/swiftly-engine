//! Music discovery from the person's own library: a radio (endless mix) from a track, album or
//! artist, and up to six daily mixes ("Für dich"). The ranking is pure (`rank_radio`,
//! `plan_daily`) so the rules are testable; the `Core` functions only gather candidates through
//! `items_ex`, which already applies parental rating and folder access, so a hidden track can
//! never enter a mix. Nothing here asks an outside service.

use std::collections::{HashMap, HashSet};

use engine_domain::{Device, EngineError, Id, ItemKind, ItemQuery, Result};
use serde::{Deserialize, Serialize};

use crate::ItemView;
use crate::{Core, Session};

/// Most tracks one radio answer holds.
pub const RADIO_MAX: usize = 500;
/// Most track ids the caller may name as "played lately".
pub const EXCLUDE_MAX: usize = 1000;
/// Most seed tracks whose co-listening is read for one radio answer.
const SEED_LOOKUP_MAX: usize = 100;
/// Tracks in one daily mix.
pub const MIX_SIZE: usize = 40;
/// A mix with fewer tracks is not shown.
pub const MIX_MIN: usize = 3;
/// Most daily mixes.
pub const MIXES_MAX: usize = 6;
/// Fewer mixes than this and the artist and decade mixes fill the row.
pub const FALLBACK_BELOW: usize = 4;
/// "Loved but not played for": the rediscover window.
pub const REDISCOVER_DAYS: i64 = 90;
const DAY_MS: i64 = 86_400_000;
/// Weekly picks: fewer tracks than this and the mix is not shown.
pub const WEEKLY_MIN: usize = 4;
/// Weekly picks: most tracks.
pub const WEEKLY_SIZE: usize = 30;
/// Weekly picks: most tracks of one artist, so one favourite artist does not fill the mix.
const WEEKLY_PER_ARTIST: usize = 4;
/// Weekly picks: a played track counts as "not heard in a long time" after this many days.
pub const WEEKLY_LONG_DAYS: i64 = 180;
/// How many tracks the scan reads at most (a very large library still answers).
const SCAN_MAX: usize = 30_000;

/// What the ranking needs to know about one track.
#[derive(Debug, Clone, PartialEq)]
pub struct Cand {
    pub id: Id,
    pub artist: Option<Id>,
    /// The artist's name, for the title of an artist mix.
    pub artist_name: Option<String>,
    pub genres: Vec<String>,
    pub year: Option<i32>,
    pub play_count: u32,
    pub favorite: bool,
    pub last_played_at: Option<i64>,
    pub added_at: i64,
    pub album: Option<Id>,
    /// The person's own rating (0..10 scale of the data row).
    pub rating: Option<f32>,
    /// Stopped early lately (filled by the affinity pass; false until then).
    pub skipped_recent: bool,
}

/// A cheap deterministic generator (xorshift), so a mix differs per day or call without a crate.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// 0.0 up to 1.0.
    fn unit(&mut self) -> f64 {
        (self.next() % 10_000) as f64 / 10_000.0
    }
}

fn hash_id(id: Id) -> u64 {
    id.as_bytes()
        .iter()
        .fold(0u64, |h, b| h.wrapping_mul(131).wrapping_add(u64::from(*b)))
}

fn lower(g: &[String]) -> HashSet<String> {
    g.iter().map(|s| s.to_lowercase()).collect()
}

/// How much the person's own habits lift a track: favourites and often played ones.
fn taste(c: &Cand) -> f64 {
    let mut s = (f64::from(c.play_count) + 1.0).ln() * 0.4;
    s = s.min(1.2);
    if c.favorite {
        s += 1.5;
    }
    s
}

/// Extra ranking inputs a caller may add; the default is "nothing known".
#[derive(Debug, Clone, Default)]
pub struct RadioHints {
    /// Tracks the autoplay already took from this seed; drives the same-artist decay.
    pub offset: usize,
    /// Related artists of the seed: artist id -> 0..1 (adds up to +2.5).
    pub related: HashMap<Id, f32>,
    /// Tracks played near the seed: track id -> 0..1 (adds up to +2.0).
    pub colisten: HashMap<Id, f32>,
    /// Tracks the person stopped early lately (same -1.0 as `Cand::skipped_recent`).
    pub skipped: HashSet<Id>,
}

/// Same-artist weight at absolute position `pos`: x0.5 every 10 tracks from the 10th on.
fn artist_decay(pos: usize) -> f64 {
    0.5f64.powi(i32::try_from(pos / 10).unwrap_or(i32::MAX))
}

/// Radio order: tracks like the seed first (same artist, shared genre, near era), lifted by what
/// the person plays and loves, a little noise so two radios differ, never a track of `exclude`,
/// the same artist never twice in a row and no more than two tracks of one album in a row when
/// anyone else is left. The same-artist lift fades with `hints.offset` plus the position, so a
/// long autoplay drifts to neighbours. Seed tracks come first when `seed_first` is set (a radio
/// from one track starts with that track).
pub fn rank_radio(
    seed: &[Cand],
    pool: &[Cand],
    exclude: &HashSet<Id>,
    seed_first: bool,
    limit: usize,
    rng_seed: u64,
    hints: &RadioHints,
) -> Vec<Id> {
    let limit = limit.min(RADIO_MAX);
    let artists: HashSet<Id> = seed.iter().filter_map(|c| c.artist).collect();
    let genres: HashSet<String> = seed.iter().flat_map(|c| lower(&c.genres)).collect();
    let years: Vec<i32> = seed.iter().filter_map(|c| c.year).collect();
    let year = (!years.is_empty()).then(|| years.iter().sum::<i32>() / years.len() as i32);
    let mut rng = Rng::new(rng_seed);
    let seed_ids: HashSet<Id> = seed.iter().map(|c| c.id).collect();

    let mut out: Vec<Id> = Vec::new();
    // (score without the same-artist lift, candidate); own and other artists apart.
    let mut same: Vec<(f64, &Cand)> = Vec::new();
    let mut others: Vec<(f64, &Cand)> = Vec::new();
    let first = seed.first().filter(|_| seed_first);
    if let Some(f) = first {
        out.push(f.id);
    }
    for c in pool {
        if exclude.contains(&c.id) || out.contains(&c.id) {
            continue;
        }
        // The seed itself is not repeated when it only is a seed of an album or artist: it still
        // may play (the person asked for it), but late.
        let mut s = 0.0;
        let cg = lower(&c.genres);
        if !genres.is_empty() && !cg.is_empty() {
            let shared = cg.intersection(&genres).count() as f64;
            s += 2.5 * shared / (genres.len().max(cg.len()) as f64);
        }
        if let (Some(y), Some(sy)) = (c.year, year) {
            let d = (y - sy).abs();
            if d <= 5 {
                s += 1.0;
            } else if d <= 10 {
                s += 0.5;
            }
        }
        if let Some(w) = c.artist.and_then(|a| hints.related.get(&a)) {
            s += 2.5 * f64::from(w.clamp(0.0, 1.0));
        }
        if let Some(w) = hints.colisten.get(&c.id) {
            s += 2.0 * f64::from(w.clamp(0.0, 1.0));
        }
        s += taste(c);
        // 0..10 scale: four stars and up.
        if c.rating.is_some_and(|r| r >= 8.0) {
            s += 0.5;
        }
        if c.skipped_recent || hints.skipped.contains(&c.id) {
            s -= 1.0;
        }
        s += rng.unit() * 1.5;
        if seed_ids.contains(&c.id) {
            s -= 1.0;
        }
        if c.artist.is_some_and(|a| artists.contains(&a)) {
            same.push((s, c));
        } else {
            others.push((s, c));
        }
    }
    let by_score =
        |a: &(f64, &Cand), b: &(f64, &Cand)| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id));
    same.sort_by(by_score);
    others.sort_by(by_score);

    // Artist cap: no one takes more than a third of the answer (but at least 3 tracks).
    let cap = (limit / 3).max(3);
    let mut per_artist: HashMap<Id, usize> = HashMap::new();
    let mut last_artist = first.and_then(|c| c.artist);
    let mut last_album = first.and_then(|c| c.album);
    let mut album_run = usize::from(last_album.is_some());
    let (mut si, mut oi) = (0usize, 0usize);
    // Tracks taken out of the two lists (by index, kept in order).
    let mut taken_same = vec![false; same.len()];
    let mut taken_others = vec![false; others.len()];
    while out.len() < limit {
        let lift = 3.0 * artist_decay(hints.offset + out.len());
        // Strictness 0: artist and album rule; 1: artist rule only; 2: anything under the cap.
        let mut pick: Option<(bool, usize)> = None;
        for strict in 0..3 {
            let ok = |c: &Cand| {
                if c.artist
                    .is_some_and(|a| per_artist.get(&a).copied().unwrap_or(0) >= cap)
                {
                    return false;
                }
                let artist_ok = c.artist.is_none() || c.artist != last_artist;
                let album_ok = c.album.is_none() || c.album != last_album || album_run < 2;
                match strict {
                    0 => artist_ok && album_ok,
                    1 => artist_ok,
                    _ => true,
                }
            };
            while si < same.len() && taken_same[si] {
                si += 1;
            }
            while oi < others.len() && taken_others[oi] {
                oi += 1;
            }
            let best_same = (si..same.len()).find(|&i| !taken_same[i] && ok(same[i].1));
            let best_other = (oi..others.len()).find(|&i| !taken_others[i] && ok(others[i].1));
            pick = match (best_same, best_other) {
                (Some(a), Some(b)) => {
                    if same[a].0 + lift >= others[b].0 {
                        Some((true, a))
                    } else {
                        Some((false, b))
                    }
                }
                (Some(a), None) => Some((true, a)),
                (None, Some(b)) => Some((false, b)),
                (None, None) => None,
            };
            if pick.is_some() {
                break;
            }
        }
        let Some((is_same, i)) = pick else { break };
        let c = if is_same {
            taken_same[i] = true;
            same[i].1
        } else {
            taken_others[i] = true;
            others[i].1
        };
        if let Some(a) = c.artist {
            *per_artist.entry(a).or_insert(0) += 1;
        }
        album_run = if c.album.is_some() && c.album == last_album {
            album_run + 1
        } else {
            1
        };
        last_album = c.album;
        last_artist = c.artist;
        out.push(c.id);
    }
    out.truncate(limit);
    out
}

/// A genre radio: the genre's own tracks first (not excluded), then it keeps refilling with the
/// closest music to the genre (its artists, genres that co-occur on its tracks, its decade, the
/// person's taste), so asking again with the played tracks as `exclude` never runs dry while the
/// library holds more.
pub fn genre_radio(
    found: &[Cand],
    all: &[Cand],
    exclude: &HashSet<Id>,
    limit: usize,
    rng_seed: u64,
) -> Vec<Id> {
    let limit = limit.min(RADIO_MAX);
    let hints = RadioHints::default();
    let mut out = rank_radio(found, found, exclude, false, limit, rng_seed, &hints);
    if out.len() < limit {
        let mut ex = exclude.clone();
        ex.extend(out.iter().copied());
        out.extend(rank_radio(
            found,
            all,
            &ex,
            false,
            limit - out.len(),
            rng_seed ^ 0x5bd1_e995,
            &hints,
        ));
    }
    out
}

/// Which kind of mix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixKind {
    /// Loved and often played tracks.
    Favourites,
    /// Loved or often played, but not heard for the rediscover window.
    Rediscover,
    /// The newest tracks in the library.
    New,
    /// One of the person's top genres.
    Genre,
    /// One of the person's most played (or biggest) artists plus similar tracks.
    Artist,
    /// One decade of the library ("90er"), from the album year.
    Decade,
    /// "Wochen-Tipps": tracks the person has not played (or not for long) that fit what they play.
    Weekly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mix {
    /// Stable within one day: `favourites`, `rediscover`, `new`, `genre-<name>`, `artist-<id>`, `decade-<year>`.
    pub id: String,
    pub kind: MixKind,
    /// The genre name of a genre mix.
    pub genre: Option<String>,
    /// The artist name of an artist mix.
    #[serde(default)]
    pub artist: Option<String>,
    /// The first year of a decade mix (1990 for "90er").
    #[serde(default)]
    pub decade: Option<i32>,
    pub track_ids: Vec<Id>,
}

fn shuffled(mut v: Vec<Id>, seed: u64) -> Vec<Id> {
    let mut r = Rng::new(seed);
    for i in (1..v.len()).rev() {
        let j = (r.next() % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
    v
}

/// The ISO week a moment falls in, counted from the first Monday after 1970-01-01 (UTC): one value per
/// Monday-to-Sunday week, so the picks change once a week and every person sees the same week.
pub fn week_index(now_ms: i64) -> i64 {
    // 1970-01-01 was a Thursday: day 4 is the first Monday.
    (now_ms.div_euclid(DAY_MS) + 3).div_euclid(7)
}

/// The "Wochen-Tipps" of one person: tracks they have not played (first) or not for
/// [`WEEKLY_LONG_DAYS`] that fit what they play (their artists and genres, weighted by plays and
/// loves). A person who plays nothing yet gets unplayed tracks of any kind. Deterministic per
/// pool and `week_seed`; `None` under [`WEEKLY_MIN`] tracks.
pub fn plan_weekly(pool: &[Cand], now: i64, week_seed: u64) -> Option<Mix> {
    let cutoff = now - WEEKLY_LONG_DAYS * DAY_MS;
    let mut artist_w: HashMap<Id, f64> = HashMap::new();
    let mut genre_w: HashMap<String, f64> = HashMap::new();
    for c in pool {
        let w = f64::from(c.play_count) + if c.favorite { 3.0 } else { 0.0 };
        if w <= 0.0 {
            continue;
        }
        if let Some(a) = c.artist {
            *artist_w.entry(a).or_default() += w;
        }
        for g in &c.genres {
            *genre_w.entry(g.to_lowercase()).or_default() += w;
        }
    }
    let max_a = artist_w.values().copied().fold(0.0, f64::max);
    let max_g = genre_w.values().copied().fold(0.0, f64::max);
    let affinity = |c: &Cand| -> f64 {
        let a = match (c.artist, max_a > 0.0) {
            (Some(a), true) => artist_w.get(&a).copied().unwrap_or(0.0) / max_a,
            _ => 0.0,
        };
        let g = if max_g > 0.0 {
            c.genres
                .iter()
                .filter_map(|g| genre_w.get(&g.to_lowercase()))
                .copied()
                .fold(0.0, f64::max)
                / max_g
        } else {
            0.0
        };
        a * 2.0 + g
    };
    // Not played at all, or not for a long time (a loved track that was heard lately stays out).
    let eligible: Vec<&Cand> = pool
        .iter()
        .filter(|c| c.play_count == 0 || c.last_played_at.is_none_or(|t| t < cutoff))
        .collect();
    let fits: Vec<&Cand> = eligible
        .iter()
        .copied()
        .filter(|c| affinity(c) > 0.0)
        .collect();
    // Too little that fits their taste: take whatever they have not heard.
    let base = if fits.len() >= WEEKLY_MIN {
        fits
    } else {
        eligible
    };
    let mut scored: Vec<(f64, &Cand)> = base
        .into_iter()
        .map(|c| {
            let unplayed = if c.play_count == 0 { 3.0 } else { 0.0 };
            let jitter = Rng::new(week_seed ^ hash_id(c.id)).unit() * 1.5;
            (unplayed + affinity(c) + jitter, c)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let mut per_artist: HashMap<Option<Id>, usize> = HashMap::new();
    let mut picked = Vec::new();
    for (_, c) in scored {
        let n = per_artist.entry(c.artist).or_default();
        if c.artist.is_some() && *n >= WEEKLY_PER_ARTIST {
            continue;
        }
        *n += 1;
        picked.push(c.id);
        if picked.len() >= WEEKLY_SIZE {
            break;
        }
    }
    if picked.len() < WEEKLY_MIN {
        return None;
    }
    Some(Mix {
        id: "weekly".into(),
        kind: MixKind::Weekly,
        genre: None,
        artist: None,
        decade: None,
        track_ids: shuffled(picked, week_seed ^ 7),
    })
}

/// Up to [`MIXES_MAX`] mixes from one person's candidates. A new person (nothing played, nothing
/// loved) still gets "new" and genre mixes; a mix with fewer than [`MIX_MIN`] tracks is left out,
/// so an empty library yields an empty list.
pub fn plan_daily(pool: &[Cand], now: i64, day_seed: u64) -> Vec<Mix> {
    let mut mixes = Vec::new();
    let take = |mut v: Vec<&Cand>, seed: u64| -> Vec<Id> {
        v.sort_by_key(|a| a.id);
        let ids: Vec<Id> = v.iter().map(|c| c.id).collect();
        shuffled(ids, seed).into_iter().take(MIX_SIZE).collect()
    };
    fn push(mixes: &mut Vec<Mix>, id: String, kind: MixKind, genre: Option<String>, ids: Vec<Id>) {
        if ids.len() >= MIX_MIN && mixes.len() < MIXES_MAX {
            mixes.push(Mix {
                id,
                kind,
                genre,
                artist: None,
                decade: None,
                track_ids: ids,
            });
        }
    }
    let cutoff = now - REDISCOVER_DAYS * DAY_MS;
    let loved = |c: &&Cand| c.favorite || c.play_count >= 3;
    let fav: Vec<&Cand> = pool
        .iter()
        .filter(|c| c.favorite || c.play_count >= 3)
        .collect();
    // Favourites: the loved ones that were heard lately, so it differs from rediscover.
    let heard_lately = |c: &&Cand| c.last_played_at.is_some_and(|t| t >= cutoff);
    push(
        &mut mixes,
        "favourites".into(),
        MixKind::Favourites,
        None,
        take(
            fav.iter().copied().filter(heard_lately).collect(),
            day_seed ^ 1,
        ),
    );
    push(
        &mut mixes,
        "rediscover".into(),
        MixKind::Rediscover,
        None,
        take(
            pool.iter()
                .filter(loved)
                .filter(|c| !heard_lately(c))
                .collect(),
            day_seed ^ 2,
        ),
    );
    // New: the most recently added, a window of the newest 60.
    let mut newest: Vec<&Cand> = pool.iter().collect();
    newest.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(a.id.cmp(&b.id)));
    newest.truncate(60);
    push(
        &mut mixes,
        "new".into(),
        MixKind::New,
        None,
        take(newest, day_seed ^ 3),
    );
    // Genres: weighted by what the person plays; a person who plays nothing gets the biggest.
    let mut weight: HashMap<String, (String, f64, usize)> = HashMap::new();
    for c in pool {
        for g in &c.genres {
            let e = weight
                .entry(g.to_lowercase())
                .or_insert_with(|| (g.clone(), 0.0, 0));
            e.1 += f64::from(c.play_count) + if c.favorite { 3.0 } else { 0.0 };
            e.2 += 1;
        }
    }
    let mut top: Vec<(String, f64, usize)> = weight.into_values().collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    for (name, _, _) in top {
        if mixes.len() >= MIXES_MAX {
            break;
        }
        let l = name.to_lowercase();
        let v: Vec<&Cand> = pool
            .iter()
            .filter(|c| c.genres.iter().any(|g| g.to_lowercase() == l))
            .collect();
        push(
            &mut mixes,
            format!("genre-{l}"),
            MixKind::Genre,
            Some(name),
            take(v, day_seed ^ 4 ^ l.len() as u64),
        );
    }
    if mixes.len() < FALLBACK_BELOW {
        fallback_mixes(&mut mixes, pool, day_seed);
    }
    mixes
}

/// Few genre tags: fill up with artist mixes (most played, else biggest artists) and decade mixes
/// (from the year), taking one of each in turn until [`FALLBACK_BELOW`] mixes stand.
fn fallback_mixes(mixes: &mut Vec<Mix>, pool: &[Cand], day_seed: u64) {
    // Artists by what the person plays, then by size.
    let mut by_artist: HashMap<Id, (f64, usize, &Cand)> = HashMap::new();
    for c in pool {
        if let (Some(a), Some(_)) = (c.artist, c.artist_name.as_ref()) {
            let e = by_artist.entry(a).or_insert((0.0, 0, c));
            e.0 += f64::from(c.play_count) + if c.favorite { 3.0 } else { 0.0 };
            e.1 += 1;
        }
    }
    let mut artists: Vec<(Id, f64, usize, &Cand)> = by_artist
        .into_iter()
        .filter(|(_, v)| v.1 >= MIX_MIN)
        .map(|(a, v)| (a, v.0, v.1, v.2))
        .collect();
    artists.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    // Decades by tracks (plays weigh in), biggest first.
    let mut by_decade: HashMap<i32, (f64, usize)> = HashMap::new();
    for c in pool {
        if let Some(y) = c.year.filter(|y| *y > 0) {
            let e = by_decade.entry(y.div_euclid(10) * 10).or_insert((0.0, 0));
            e.0 += f64::from(c.play_count);
            e.1 += 1;
        }
    }
    let mut decades: Vec<(i32, f64, usize)> = by_decade
        .into_iter()
        .filter(|(_, v)| v.1 >= MIX_MIN)
        .map(|(d, v)| (d, v.0, v.1))
        .collect();
    decades.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));

    let (mut ai, mut di) = (0, 0);
    while mixes.len() < FALLBACK_BELOW && (ai < artists.len() || di < decades.len()) {
        if ai < artists.len() {
            let (aid, _, _, first) = &artists[ai];
            ai += 1;
            let seed: Vec<Cand> = pool
                .iter()
                .filter(|c| c.artist == Some(*aid))
                .cloned()
                .collect();
            let ids = rank_radio(
                &seed,
                pool,
                &HashSet::new(),
                false,
                MIX_SIZE,
                day_seed ^ 5 ^ hash_id(*aid),
                &RadioHints::default(),
            );
            if ids.len() >= MIX_MIN && mixes.len() < MIXES_MAX {
                mixes.push(Mix {
                    id: format!("artist-{aid}"),
                    kind: MixKind::Artist,
                    genre: None,
                    artist: first.artist_name.clone(),
                    decade: None,
                    track_ids: ids,
                });
            }
        }
        if mixes.len() < FALLBACK_BELOW && di < decades.len() {
            let (d, _, _) = decades[di];
            di += 1;
            let mut v: Vec<&Cand> = pool
                .iter()
                .filter(|c| c.year.is_some_and(|y| y > 0 && y.div_euclid(10) * 10 == d))
                .collect();
            v.sort_by_key(|c| c.id);
            let ids: Vec<Id> = shuffled(v.iter().map(|c| c.id).collect(), day_seed ^ 6 ^ d as u64)
                .into_iter()
                .take(MIX_SIZE)
                .collect();
            if ids.len() >= MIX_MIN && mixes.len() < MIXES_MAX {
                mixes.push(Mix {
                    id: format!("decade-{d}"),
                    kind: MixKind::Decade,
                    genre: None,
                    artist: None,
                    decade: Some(d),
                    track_ids: ids,
                });
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MixCache {
    /// Days since 1970 (UTC) the mixes were made for.
    day: i64,
    mixes: Vec<Mix>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WeeklyCache {
    /// [`week_index`] the picks were made for.
    week: i64,
    /// `None` when the person had too little to pick from.
    mix: Option<Mix>,
}

fn cache_key(s: &Session) -> String {
    format!("music.mixes.{}", s.user.id)
}

fn cand_of(v: &ItemView, album_year: &HashMap<Id, i32>) -> Cand {
    let d = v.data.as_ref();
    Cand {
        id: v.row.id,
        artist: v
            .music
            .as_ref()
            .and_then(|m| m.artist.as_ref())
            .map(|(i, _)| *i),
        artist_name: v
            .music
            .as_ref()
            .and_then(|m| m.artist.as_ref())
            .map(|(_, n)| n.clone()),
        genres: v.genres.clone(),
        year: v.row.year.or_else(|| {
            v.music
                .as_ref()
                .and_then(|m| m.album.as_ref())
                .and_then(|(a, _)| album_year.get(a).copied())
        }),
        play_count: d.map_or(0, |d| d.play_count),
        favorite: d.is_some_and(|d| d.is_favorite),
        last_played_at: d.and_then(|d| d.last_played_at),
        added_at: v.row.added_at,
        album: v
            .music
            .as_ref()
            .and_then(|m| m.album.as_ref())
            .map(|(i, _)| *i),
        rating: d.and_then(|d| d.rating).map(|r| r as f32),
        skipped_recent: false,
    }
}

impl Core {
    /// Every present, visible track of the person with their play data.
    pub(crate) fn mix_pool(&self, s: &Session, parent: Option<Id>) -> Result<Vec<Cand>> {
        let mut years: HashMap<Id, i32> = HashMap::new();
        if parent.is_none() {
            let mut start = 0;
            loop {
                let page = self.items_ex(
                    s,
                    ItemQuery {
                        kinds: vec![ItemKind::Album],
                        recursive: true,
                        hide_missing: true,
                        start,
                        limit: ItemQuery::MAX_LIMIT,
                        ..ItemQuery::default()
                    },
                    false,
                )?;
                let n = page.items.len();
                years.extend(
                    page.items
                        .iter()
                        .filter_map(|a| a.row.year.map(|y| (a.row.id, y))),
                );
                if n < ItemQuery::MAX_LIMIT as usize || start as usize > SCAN_MAX {
                    break;
                }
                start += ItemQuery::MAX_LIMIT;
            }
        }
        let mut out = Vec::new();
        let mut start = 0;
        loop {
            let page = self.items_ex(
                s,
                ItemQuery {
                    kinds: vec![ItemKind::Track],
                    recursive: true,
                    parent,
                    hide_missing: true,
                    start,
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                },
                false,
            )?;
            let n = page.items.len();
            out.extend(page.items.iter().map(|v| cand_of(v, &years)));
            if n < ItemQuery::MAX_LIMIT as usize || out.len() >= SCAN_MAX {
                break;
            }
            start += ItemQuery::MAX_LIMIT;
        }
        Ok(out)
    }

    /// A radio from a track, album or artist the person can see, or from a genre name (then
    /// `seed` is optional; a genre without visible tracks is `NotFound`): the track ids
    /// in play order, never one of `exclude` (what played lately). Ask again with the new tail
    /// of the queue as `exclude` for more.
    pub fn music_radio(
        &self,
        s: &Session,
        seed: Option<Id>,
        genre: Option<&str>,
        exclude: &[Id],
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Id>> {
        self.require_playback(s)?;
        let all = self.music_pool(s)?;
        let genre = genre
            .map(|g| g.trim().to_lowercase())
            .filter(|g| !g.is_empty());
        let (seed_cands, seed_first, seed): (Vec<Cand>, bool, Id) = if let Some(g) = genre {
            let found: Vec<Cand> = all
                .iter()
                .filter(|c| c.genres.iter().any(|x| x.to_lowercase() == g))
                .cloned()
                .collect();
            if found.is_empty() {
                return Err(EngineError::NotFound);
            }
            let ex: HashSet<Id> = exclude.iter().take(EXCLUDE_MAX).copied().collect();
            let rng = u64::try_from(self.now()).unwrap_or(1) ^ g.len() as u64;
            return Ok(genre_radio(
                &found,
                &all,
                &ex,
                limit.clamp(1, RADIO_MAX),
                rng,
            ));
        } else {
            let seed = seed.ok_or(EngineError::NotFound)?;
            let v = self.item(s, seed)?;
            let (c, f) = self.radio_seed(s, &v, seed, &all)?;
            (c, f, seed)
        };
        if seed_cands.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, RADIO_MAX);
        let (ex, hints) = self.radio_inputs(s, &seed_cands, all.len(), exclude, limit, offset);
        let rng = u64::try_from(self.now()).unwrap_or(1) ^ hash_id(seed);
        Ok(rank_radio(
            &seed_cands,
            &all,
            &ex,
            seed_first,
            limit,
            rng,
            &hints,
        ))
    }

    /// A radio from a set of tracks (a playlist, the tracks naming a guest artist): the same
    /// ranking as [`Core::music_radio`], with no seed track first. Seeds that are no visible
    /// track are ignored; no seed left means an empty answer.
    pub fn music_radio_tracks(
        &self,
        s: &Session,
        seeds: &[Id],
        exclude: &[Id],
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Id>> {
        self.require_playback(s)?;
        let want: HashSet<Id> = seeds.iter().copied().collect();
        let all = self.music_pool(s)?;
        let seed_cands: Vec<Cand> = all
            .iter()
            .filter(|c| want.contains(&c.id))
            .cloned()
            .collect();
        let Some(first) = seed_cands.first() else {
            return Ok(Vec::new());
        };
        let rng = u64::try_from(self.now()).unwrap_or(1) ^ hash_id(first.id);
        let limit = limit.clamp(1, RADIO_MAX);
        let (ex, hints) = self.radio_inputs(s, &seed_cands, all.len(), exclude, limit, offset);
        Ok(rank_radio(
            &seed_cands,
            &all,
            &ex,
            false,
            limit,
            rng,
            &hints,
        ))
    }

    /// What a radio must skip and the local hints: the caller's `exclude`, plus the person's last
    /// 200 played tracks while the pool stays at least twice the limit (a small library still
    /// fills), related artists and co-listened tracks of the seed, and early skips.
    fn radio_inputs(
        &self,
        s: &Session,
        seed: &[Cand],
        pool_len: usize,
        exclude: &[Id],
        limit: usize,
        offset: usize,
    ) -> (HashSet<Id>, RadioHints) {
        let mut ex: HashSet<Id> = exclude.iter().take(EXCLUDE_MAX).copied().collect();
        let signals = self.music_user_signals(s.user.id);
        let seed_ids: HashSet<Id> = seed.iter().map(|c| c.id).collect();
        let recent: Vec<Id> = signals
            .recent
            .iter()
            .filter(|i| !ex.contains(i) && !seed_ids.contains(i))
            .copied()
            .collect();
        if pool_len.saturating_sub(ex.len() + recent.len()) >= limit * 2 {
            ex.extend(recent);
        }
        // One lookup per distinct artist, and co-listening from the first SEED_LOOKUP_MAX
        // tracks only: a 3000-track playlist seed must not cost thousands of reads per refill.
        let mut artists: Vec<Id> = seed.iter().filter_map(|c| c.artist).collect();
        artists.sort_unstable();
        artists.dedup();
        let tracks: Vec<Id> = seed.iter().take(SEED_LOOKUP_MAX).map(|c| c.id).collect();
        let hints = RadioHints {
            offset,
            related: self.music_related_artists(&artists),
            colisten: self.music_colisten(&tracks),
            skipped: signals.skipped,
        };
        (ex, hints)
    }

    fn radio_seed(
        &self,
        s: &Session,
        v: &ItemView,
        seed: Id,
        all: &[Cand],
    ) -> Result<(Vec<Cand>, bool)> {
        Ok(match v.row.kind {
            ItemKind::Track => (all.iter().filter(|c| c.id == seed).cloned().collect(), true),
            ItemKind::Album => {
                let ids: HashSet<Id> = self
                    .mix_pool(s, Some(seed))?
                    .into_iter()
                    .map(|c| c.id)
                    .collect();
                (
                    all.iter()
                        .filter(|c| ids.contains(&c.id))
                        .cloned()
                        .collect(),
                    false,
                )
            }
            ItemKind::Artist => {
                let ids: HashSet<Id> = self
                    .mix_pool(s, Some(seed))?
                    .into_iter()
                    .map(|c| c.id)
                    .collect();
                (
                    all.iter()
                        .filter(|c| ids.contains(&c.id))
                        .cloned()
                        .collect(),
                    false,
                )
            }
            _ => return Err(EngineError::NotFound),
        })
    }

    /// The person's daily mixes plus, when there are enough fitting tracks, the weekly picks
    /// (last). Both are made once (per day, per week) and kept (settings store); tracks that
    /// became hidden or missing drop out on every read and a mix that got too small goes away.
    pub fn music_mixes(&self, s: &Session) -> Result<Vec<Mix>> {
        self.require_playback(s)?;
        let mut mixes = self.cached_daily(s)?;
        mixes.extend(self.cached_weekly(s)?);
        Ok(mixes
            .into_iter()
            .map(|mut m| {
                m.track_ids.retain(|id| {
                    self.visible_row(s, *id)
                        .is_ok_and(|r| r.kind == ItemKind::Track && r.missing_since.is_none())
                });
                m
            })
            .filter(|m| {
                m.track_ids.len()
                    >= if m.kind == MixKind::Weekly {
                        WEEKLY_MIN
                    } else {
                        MIX_MIN
                    }
            })
            .collect())
    }

    fn cached_daily(&self, s: &Session) -> Result<Vec<Mix>> {
        let day = self.now().div_euclid(DAY_MS);
        let cached = self
            .r()
            .settings
            .get(&cache_key(s))?
            .and_then(|v| serde_json::from_value::<MixCache>(v).ok())
            .filter(|c| c.day == day);
        if let Some(c) = cached {
            return Ok(c.mixes);
        }
        let pool = self.mix_pool(s, None)?;
        let seed = (day as u64).wrapping_mul(0x9E37_79B9) ^ hash_id(s.user.id);
        let mixes = plan_daily(&pool, self.now(), seed);
        let v = serde_json::to_value(MixCache {
            day,
            mixes: mixes.clone(),
        })
        .map_err(|e| EngineError::Io(e.to_string()))?;
        self.r().settings.set(&cache_key(s), v, self.now())?;
        Ok(mixes)
    }

    fn cached_weekly(&self, s: &Session) -> Result<Option<Mix>> {
        let week = week_index(self.now());
        let key = format!("music.weekly.{}", s.user.id);
        let cached = self
            .r()
            .settings
            .get(&key)?
            .and_then(|v| serde_json::from_value::<WeeklyCache>(v).ok())
            .filter(|c| c.week == week);
        if let Some(c) = cached {
            return Ok(c.mix);
        }
        let pool = self.mix_pool(s, None)?;
        let seed = (week as u64).wrapping_mul(0x9E37_79B9) ^ hash_id(s.user.id) ^ 0x5745_454B;
        let mix = plan_weekly(&pool, self.now(), seed);
        let v = serde_json::to_value(WeeklyCache {
            week,
            mix: mix.clone(),
        })
        .map_err(|e| EngineError::Io(e.to_string()))?;
        self.r().settings.set(&key, v, self.now())?;
        Ok(mix)
    }

    /// People who may play music and have no mixes (today) or picks (this week) stored yet.
    fn mixes_missing(&self) -> Result<Vec<engine_domain::User>> {
        let (day, week) = (self.now().div_euclid(DAY_MS), week_index(self.now()));
        Ok(self
            .r()
            .users
            .list()?
            .into_iter()
            .filter(|u| !u.policy.is_disabled && u.policy.enable_media_playback)
            .filter(|u| !self.mixes_ready(u.id, day, week))
            .collect())
    }

    /// Whether the night job has anyone to make mixes for.
    pub fn music_mixes_pending(&self) -> bool {
        self.music_affinity_stale() || self.mixes_missing().map_or(true, |m| !m.is_empty())
    }

    /// The night job: makes today's mixes and this week's picks for everybody who may play music,
    /// so the first open of the day is a read. Whoever has them already is skipped without
    /// reading the library. A person with a failing library read does not stop the others.
    /// Returns how many people were prepared and how many failed.
    pub fn prepare_music_mixes(&self) -> (usize, usize) {
        // The similar-music tables are rebuilt once a day in the same window.
        if self.music_affinity_stale()
            && let Err(e) = self.rebuild_music_affinity()
        {
            tracing::warn!(error = %e, "music affinity: the night rebuild failed");
        }
        let users = match self.mixes_missing() {
            Ok(u) => u,
            Err(e) => {
                tracing::warn!(error = %e, "music mixes: the people can not be listed");
                return (0, 1);
            }
        };
        let (mut made, mut failed) = (0, 0);
        for user in users {
            let now = self.now();
            let s = Session {
                device: Device {
                    id: user.id,
                    user_id: user.id,
                    device_id: "music-mixes".to_owned(),
                    name: "Music mixes".to_owned(),
                    app: "Swiftly".to_owned(),
                    app_version: String::new(),
                    token_hash: String::new(),
                    created_at: now,
                    last_seen_at: now,
                    last_ip: None,
                    pin_login: false,
                },
                user,
            };
            match self.cached_daily(&s).and_then(|_| self.cached_weekly(&s)) {
                Ok(_) => made += 1,
                Err(e) => {
                    failed += 1;
                    tracing::warn!(error = %e, "music mixes: one person's mixes can not be made");
                }
            }
        }
        (made, failed)
    }

    /// Whether today's mixes and this week's picks are stored for that person.
    fn mixes_ready(&self, user: Id, day: i64, week: i64) -> bool {
        let get = |key: String| self.r().settings.get(&key).ok().flatten();
        get(format!("music.mixes.{user}"))
            .and_then(|v| serde_json::from_value::<MixCache>(v).ok())
            .is_some_and(|c| c.day == day)
            && get(format!("music.weekly.{user}"))
                .and_then(|v| serde_json::from_value::<WeeklyCache>(v).ok())
                .is_some_and(|c| c.week == week)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    fn c(n: u8, artist: u8, genre: &str) -> Cand {
        Cand {
            id: id(n),
            artist: Some(id(artist)),
            artist_name: Some(format!("Artist {artist}")),
            genres: if genre.is_empty() {
                Vec::new()
            } else {
                vec![genre.into()]
            },
            year: Some(2000),
            play_count: 0,
            favorite: false,
            last_played_at: None,
            added_at: i64::from(n),
            album: None,
            rating: None,
            skipped_recent: false,
        }
    }

    fn rank(
        seed: &[Cand],
        pool: &[Cand],
        ex: &HashSet<Id>,
        first: bool,
        n: usize,
        r: u64,
    ) -> Vec<Id> {
        rank_radio(seed, pool, ex, first, n, r, &RadioHints::default())
    }

    #[test]
    fn radio_never_repeats_and_skips_the_excluded() {
        let pool: Vec<Cand> = (1..=30).map(|n| c(n, 100 + n % 7, "Rock")).collect();
        let ex: HashSet<Id> = (1..=10).map(id).collect();
        let r = rank(&pool[..1], &pool, &ex, true, 20, 7);
        let uniq: HashSet<Id> = r.iter().copied().collect();
        assert_eq!(uniq.len(), r.len());
        assert!(r.iter().skip(1).all(|i| !ex.contains(i)));
    }

    #[test]
    fn a_genre_radio_with_one_track_starts_with_it_then_keeps_going_without_repeats() {
        let mut pool: Vec<Cand> = vec![c(1, 50, "Polka")];
        pool.extend((2..=12).map(|n| c(n, 60 + n, "Rock")));
        let r = genre_radio(&pool[..1], &pool, &HashSet::new(), 8, 5);
        assert_eq!(r[0], id(1));
        assert_eq!(r.len(), 8);
        let uniq: HashSet<Id> = r.iter().copied().collect();
        assert_eq!(uniq.len(), r.len());
        // Asked again with what played: the genre track is gone, others still come.
        let ex: HashSet<Id> = r.iter().copied().collect();
        let more = genre_radio(&pool[..1], &pool, &ex, 8, 6);
        assert!(!more.is_empty() && more.iter().all(|i| !ex.contains(i)));
    }

    #[test]
    fn a_genre_radio_plays_the_genre_first_then_related_music() {
        let mut pool: Vec<Cand> = (1..=3).map(|n| c(n, 50 + n, "Jazz")).collect();
        let mut blue = c(4, 54, "Blues");
        blue.genres.push("Jazz".into()); // co-occurs with Jazz: Blues is related
        pool.push(blue);
        pool.push(c(5, 55, "Blues")); // not Jazz, but a related genre
        pool.extend((6..=12).map(|n| {
            let mut m = c(n, 60 + n, "Metal");
            m.year = Some(1960);
            m
        }));
        let found: Vec<Cand> = pool[..4].to_vec();
        let ex: HashSet<Id> = [id(2)].into();
        let r = genre_radio(&found, &pool, &ex, 6, 9);
        assert!(!r.contains(&id(2)), "exclude holds");
        let head: HashSet<Id> = r[..3].iter().copied().collect();
        assert_eq!(head, [id(1), id(3), id(4)].into(), "genre tracks first");
        assert_eq!(r[3], id(5), "related genre next");
        assert_eq!(r.len(), 6);
    }

    #[test]
    fn radio_starts_with_the_seed_track_and_prefers_its_genre() {
        let mut pool: Vec<Cand> = (1..=10).map(|n| c(n, 50 + n, "Jazz")).collect();
        pool.extend((11..=20).map(|n| c(n, 50 + n, "Metal")));
        let r = rank(&pool[..1], &pool, &HashSet::new(), true, 8, 3);
        assert_eq!(r[0], id(1));
        let jazz = r.iter().filter(|i| i.as_bytes()[0] <= 10).count();
        assert!(jazz >= 7, "genre match leads: {jazz}");
    }

    #[test]
    fn favourites_weigh_more() {
        let mut pool: Vec<Cand> = (1..=20).map(|n| c(n, 50 + n, "Pop")).collect();
        pool[15].favorite = true;
        pool[15].play_count = 20;
        let mut hits = 0;
        for seed in 0..20 {
            let r = rank(&pool[..1], &pool, &HashSet::new(), true, 3, seed);
            if r.contains(&id(16)) {
                hits += 1;
            }
        }
        assert!(
            hits >= 18,
            "the loved track nearly always makes the top: {hits}"
        );
    }

    #[test]
    fn the_same_artist_does_not_play_twice_in_a_row_and_is_capped() {
        let mut pool: Vec<Cand> = (1..=20).map(|n| c(n, 1, "Pop")).collect();
        pool.extend((21..=40).map(|n| c(n, 2 + n % 5, "Pop")));
        let r = rank(&pool[..1], &pool, &HashSet::new(), true, 30, 11);
        let by = |i: &Id| pool.iter().find(|c| c.id == *i).unwrap().artist;
        for w in r.windows(2) {
            assert_ne!(by(&w[0]), by(&w[1]));
        }
        assert!(r.iter().filter(|i| by(i) == Some(id(1))).count() <= 11);
    }

    #[test]
    fn at_most_two_tracks_of_one_album_in_a_row() {
        let mut pool: Vec<Cand> = (1..=8).map(|n| c(n, 10 + n, "Pop")).collect();
        for p in &mut pool[..6] {
            p.album = Some(id(200)); // six artists share one (compilation) album
            p.favorite = true; // and lead the ranking
        }
        let r = rank(&pool[..1], &pool, &HashSet::new(), false, 8, 4);
        assert_eq!(r.len(), 8);
        let album = |i: &Id| pool.iter().find(|c| c.id == *i).unwrap().album;
        for w in r.windows(3) {
            let same = |a: &Id, b: &Id| album(a).is_some() && album(a) == album(b);
            assert!(
                !(same(&w[0], &w[1]) && same(&w[1], &w[2])),
                "three in a row: {r:?}"
            );
        }
    }

    #[test]
    fn the_same_artist_lift_decays_every_ten_tracks() {
        assert!((artist_decay(0) - 1.0).abs() < 1e-9 && (artist_decay(9) - 1.0).abs() < 1e-9);
        assert!((artist_decay(10) - 0.5).abs() < 1e-9 && (artist_decay(19) - 0.5).abs() < 1e-9);
        assert!((artist_decay(25) - 0.25).abs() < 1e-9);
        // Seed artist 1 against 40 tracks of other artists in the same genre and era: at offset 0
        // the seed artist leads, far into an autoplay it no longer does.
        let mut pool: Vec<Cand> = (1..=12).map(|n| c(n, 1, "Pop")).collect();
        pool.extend((21..=60).map(|n| c(n, 100 + n, "Pop")));
        let count_a = |offset: usize| {
            let h = RadioHints {
                offset,
                ..RadioHints::default()
            };
            let r = rank_radio(&pool[..1], &pool, &HashSet::new(), false, 15, 3, &h);
            r.iter().filter(|i| i.as_bytes()[0] <= 12).count()
        };
        assert!(
            count_a(0) > count_a(60),
            "{} vs {}",
            count_a(0),
            count_a(60)
        );
    }

    #[test]
    fn the_same_input_gives_the_same_list_and_another_seed_another_order() {
        let pool: Vec<Cand> = (1..=40).map(|n| c(n, 50 + n % 9, "Rock")).collect();
        let a = rank(&pool[..1], &pool, &HashSet::new(), true, 20, 42);
        assert_eq!(a, rank(&pool[..1], &pool, &HashSet::new(), true, 20, 42));
        assert_ne!(a, rank(&pool[..1], &pool, &HashSet::new(), true, 20, 44));
    }

    #[test]
    fn hints_lift_related_artists_and_colistened_tracks() {
        let pool: Vec<Cand> = (1..=20).map(|n| c(n, 50 + n, "Pop")).collect();
        let mut h = RadioHints::default();
        h.related.insert(id(50 + 7), 1.0);
        h.colisten.insert(id(12), 1.0);
        let r = rank_radio(&pool[..1], &pool, &HashSet::new(), true, 4, 5, &h);
        assert!(r.contains(&id(7)) && r.contains(&id(12)), "{r:?}");
    }

    #[test]
    fn a_recently_skipped_track_sinks_and_a_high_rating_lifts() {
        let mut pool: Vec<Cand> = (1..=20).map(|n| c(n, 50 + n, "Pop")).collect();
        pool[2].skipped_recent = true;
        pool[9].rating = Some(9.0);
        let (mut skipped, mut rated) = (0, 0);
        for s in 0..30 {
            let r = rank(&pool[..1], &pool, &HashSet::new(), true, 6, s);
            skipped += usize::from(r.contains(&id(3)));
            rated += usize::from(r.contains(&id(10)));
        }
        assert!(rated > skipped, "rated {rated} vs skipped {skipped}");
    }

    #[test]
    fn an_early_skip_from_the_hints_sinks_like_the_flag() {
        let pool: Vec<Cand> = (1..=20).map(|n| c(n, 50 + n, "Pop")).collect();
        let h = RadioHints {
            skipped: [id(3)].into(),
            ..RadioHints::default()
        };
        let (mut with, mut without) = (0, 0);
        for s in 0..30 {
            let r = rank_radio(&pool[..1], &pool, &HashSet::new(), true, 6, s, &h);
            with += usize::from(r.contains(&id(3)));
            let r = rank(&pool[..1], &pool, &HashSet::new(), true, 6, s);
            without += usize::from(r.contains(&id(3)));
        }
        assert!(with < without, "skipped {with} vs plain {without}");
    }

    #[test]
    fn the_radio_cap_allows_five_hundred() {
        assert_eq!(RADIO_MAX, 500);
        let pool: Vec<Cand> = (1..=200).map(|n| c(n, 1 + n % 40, "Pop")).collect();
        // A cap of limit/3 per artist still lets a big pool fill a long answer.
        assert!(rank(&pool[..1], &pool, &HashSet::new(), false, 500, 1).len() >= 120);
    }

    proptest::proptest! {
        #[test]
        fn rank_output_is_a_clean_subset_of_the_pool(
            specs in proptest::collection::vec((0u8..5, 0u8..4, 0u8..3), 1..60),
            excl in proptest::collection::vec(0usize..60, 0..20),
            limit in 1usize..40,
            seed in proptest::prelude::any::<u64>(),
            offset in 0usize..80,
        ) {
            let pool: Vec<Cand> = specs
                .iter()
                .enumerate()
                .map(|(i, (a, g, al))| {
                    let mut k = c(i as u8 + 1, *a, ["Rock", "Pop", "Jazz", ""][*g as usize]);
                    if *a == 4 {
                        k.artist = None;
                    }
                    k.album = (*al > 0).then(|| id(200 + *al + *a * 3));
                    k
                })
                .collect();
            let ex: HashSet<Id> = excl
                .iter()
                .filter(|i| **i < pool.len())
                .map(|i| pool[*i].id)
                .collect();
            let h = RadioHints { offset, ..RadioHints::default() };
            let r = rank_radio(&pool[..1], &pool, &ex, false, limit, seed, &h);
            let ids: HashSet<Id> = pool.iter().map(|c| c.id).collect();
            let uniq: HashSet<Id> = r.iter().copied().collect();
            proptest::prop_assert_eq!(uniq.len(), r.len());
            proptest::prop_assert!(r.len() <= limit);
            for i in &r {
                proptest::prop_assert!(ids.contains(i) && !ex.contains(i));
            }
            // No artist twice in a row unless nobody else was left (under the artist cap).
            let cap = (limit / 3).max(3);
            let by = |i: &Id| pool.iter().find(|c| c.id == *i).unwrap().artist;
            for (n, w) in r.windows(2).enumerate() {
                let (x, y) = (by(&w[0]), by(&w[1]));
                if x.is_some() && x == y {
                    let taken: HashSet<Id> = r[..=n].iter().copied().collect();
                    let other = pool.iter().any(|c| {
                        !ex.contains(&c.id)
                            && !taken.contains(&c.id)
                            && c.artist != x
                            && c.artist.is_none_or(|a| {
                                r[..=n].iter().filter(|i| by(i) == Some(a)).count() < cap
                            })
                    });
                    proptest::prop_assert!(!other, "repeat while others were left: {r:?}");
                }
            }
        }
    }

    #[test]
    fn rediscover_is_loved_but_unheard_for_90_days() {
        let now = 1_000 * DAY_MS;
        let mut pool: Vec<Cand> = (1..=12).map(|n| c(n, 5, "Pop")).collect();
        for (i, p) in pool.iter_mut().enumerate() {
            p.favorite = true;
            // 1-6 heard yesterday, 7-12 heard 200 days ago.
            p.last_played_at = Some(if i < 6 {
                now - DAY_MS
            } else {
                now - 200 * DAY_MS
            });
        }
        let m = plan_daily(&pool, now, 5);
        let re = m.iter().find(|m| m.kind == MixKind::Rediscover).unwrap();
        assert_eq!(re.track_ids.len(), 6);
        assert!(re.track_ids.iter().all(|i| i.as_bytes()[0] >= 7));
        let fav = m.iter().find(|m| m.kind == MixKind::Favourites).unwrap();
        assert!(fav.track_ids.iter().all(|i| i.as_bytes()[0] <= 6));
    }

    #[test]
    fn a_new_person_gets_new_and_genre_mixes_and_an_empty_library_none() {
        let pool: Vec<Cand> = (1..=9)
            .map(|n| c(n, n, if n < 5 { "Rock" } else { "Soul" }))
            .collect();
        let m = plan_daily(&pool, 10 * DAY_MS, 1);
        assert!(m.iter().any(|m| m.kind == MixKind::New));
        assert!(m.iter().any(|m| m.kind == MixKind::Genre));
        assert!(m.iter().all(|m| m.kind != MixKind::Favourites));
        assert!(plan_daily(&[], 0, 1).is_empty());
        assert!(plan_daily(&pool[..2], 0, 1).is_empty());
    }

    #[test]
    fn at_most_six_mixes_and_the_day_decides_the_order() {
        let pool: Vec<Cand> = (1..=60)
            .map(|n| {
                c(
                    n,
                    n,
                    ["A", "B", "C", "D", "E", "F", "G", "H"][usize::from(n) % 8],
                )
            })
            .collect();
        let a = plan_daily(&pool, 10 * DAY_MS, 1);
        assert!(a.len() <= MIXES_MAX);
        assert_eq!(a, plan_daily(&pool, 10 * DAY_MS, 1));
        assert_ne!(
            a[0].track_ids,
            plan_daily(&pool, 11 * DAY_MS, 2)[0].track_ids
        );
    }

    /// A library without genre tags: three tracks per artist, years in two decades.
    fn untagged() -> Vec<Cand> {
        (1..=24)
            .map(|n| {
                let mut x = c(n, 1 + (n - 1) / 3, "");
                x.year = Some(if n <= 12 { 1994 } else { 2008 });
                x
            })
            .collect()
    }

    #[test]
    fn without_genres_artist_and_decade_mixes_fill_the_row() {
        let pool = untagged();
        let a = plan_daily(&pool, 10 * DAY_MS, 1);
        assert!(
            a.len() >= FALLBACK_BELOW && a.len() <= MIXES_MAX,
            "{}",
            a.len()
        );
        let artist = a.iter().find(|m| m.kind == MixKind::Artist).unwrap();
        assert!(artist.artist.as_deref().unwrap().starts_with("Artist "));
        assert!(artist.id.starts_with("artist-") && artist.track_ids.len() <= MIX_SIZE);
        let dec = a.iter().find(|m| m.kind == MixKind::Decade).unwrap();
        assert!(matches!(dec.decade, Some(1990 | 2000)));
        assert!(dec.id.starts_with("decade-"));
        assert!(a.iter().all(|m| m.kind != MixKind::Genre));
        // Same day, same answer; no mix repeats a track.
        assert_eq!(a, plan_daily(&pool, 10 * DAY_MS, 1));
        for m in &a {
            let u: HashSet<Id> = m.track_ids.iter().copied().collect();
            assert_eq!(u.len(), m.track_ids.len(), "{}", m.id);
        }
    }

    #[test]
    fn the_most_played_artist_leads_the_artist_mixes() {
        let mut pool = untagged();
        for p in pool.iter_mut().filter(|p| p.artist == Some(id(5))) {
            p.play_count = 50;
        }
        let a = plan_daily(&pool, 10 * DAY_MS, 1);
        let first = a.iter().find(|m| m.kind == MixKind::Artist).unwrap();
        assert_eq!(first.artist.as_deref(), Some("Artist 5"));
    }

    #[test]
    fn the_fallback_stays_away_when_enough_mixes_exist() {
        let pool: Vec<Cand> = (1..=60)
            .map(|n| {
                c(
                    n,
                    n,
                    ["A", "B", "C", "D", "E", "F", "G", "H"][usize::from(n) % 8],
                )
            })
            .collect();
        let a = plan_daily(&pool, 10 * DAY_MS, 1);
        assert!(
            a.iter()
                .all(|m| m.kind != MixKind::Artist && m.kind != MixKind::Decade)
        );
        assert!(plan_daily(&untagged()[..2], 0, 1).is_empty());
    }

    const NOW: i64 = 1_800_000_000_000;

    fn played(mut c: Cand, plays: u32, days_ago: i64) -> Cand {
        c.play_count = plays;
        c.last_played_at = Some(NOW - days_ago * DAY_MS);
        c
    }

    #[test]
    fn weekly_picks_unplayed_tracks_of_played_artists_and_genres_first() {
        // Artist 1 / Rock is what the person plays; tracks 1-5 are played lately.
        let mut pool: Vec<Cand> = (1..=5).map(|n| played(c(n, 1, "Rock"), 9, 2)).collect();
        // Unplayed: three of the same artist, three of the same genre, two of something else.
        pool.extend((10..=12).map(|n| c(n, 1, "Rock")));
        pool.extend((20..=22).map(|n| c(n, 2, "Rock")));
        pool.extend((30..=31).map(|n| c(n, 3, "Polka")));
        let m = plan_weekly(&pool, NOW, 5).unwrap();
        assert_eq!(m.kind, MixKind::Weekly);
        assert_eq!(m.id, "weekly");
        // Nothing played lately comes back, and the unfitting Polka stays out.
        assert!(
            m.track_ids
                .iter()
                .all(|i| ![1, 2, 3, 4, 5, 30, 31].iter().any(|n| *i == id(*n)))
        );
        assert_eq!(m.track_ids.len(), 6);
    }

    #[test]
    fn weekly_takes_long_unplayed_tracks_but_not_recent_ones() {
        let mut pool = vec![played(c(1, 1, "Rock"), 8, 1)];
        // Played, but 200 days ago: counts as not heard for a long time.
        pool.extend((2..=5).map(|n| played(c(n, 1, "Rock"), 2, 200)));
        pool.push(played(c(6, 1, "Rock"), 2, 10));
        let m = plan_weekly(&pool, NOW, 1).unwrap();
        let got: HashSet<Id> = m.track_ids.iter().copied().collect();
        assert_eq!(got, (2..=5).map(id).collect());
    }

    #[test]
    fn weekly_is_deterministic_per_week_and_changes_with_the_week() {
        let mut pool: Vec<Cand> = (1..=5).map(|n| played(c(n, 1, "Rock"), 9, 2)).collect();
        pool.extend((10..=70).map(|n| c(n, 10 + n % 9, "Rock")));
        let a = plan_weekly(&pool, NOW, 11).unwrap();
        assert_eq!(a, plan_weekly(&pool, NOW, 11).unwrap());
        assert!(a.track_ids.len() <= WEEKLY_SIZE);
        let b = plan_weekly(&pool, NOW, 12).unwrap();
        assert_ne!(a.track_ids, b.track_ids);
        // Pool order does not matter.
        pool.reverse();
        assert_eq!(a, plan_weekly(&pool, NOW, 11).unwrap());
    }

    #[test]
    fn weekly_caps_one_artist_and_still_takes_a_long_unheard_track() {
        let mut pool: Vec<Cand> = (1..=12).map(|n| c(n, 1, "Rock")).collect();
        pool.push(played(c(50, 2, "Rock"), 20, 300));
        let m = plan_weekly(&pool, NOW, 3).unwrap();
        // One artist fills at most four slots; the long-ago track of another artist is in.
        let of_one = m
            .track_ids
            .iter()
            .filter(|i| (1..=12).any(|n| **i == id(n)))
            .count();
        assert_eq!(of_one, WEEKLY_PER_ARTIST);
        assert!(m.track_ids.contains(&id(50)));
    }

    #[test]
    fn weekly_falls_back_to_unplayed_when_little_fits_and_hides_under_four() {
        // Nothing played at all: any unplayed tracks do.
        let pool: Vec<Cand> = (1..=6).map(|n| c(n, n, "")).collect();
        assert_eq!(plan_weekly(&pool, NOW, 1).unwrap().track_ids.len(), 6);
        // Only one fits the taste: the rest of the unheard fills up.
        let mut pool: Vec<Cand> = (1..=3).map(|n| played(c(n, 1, "Rock"), 9, 1)).collect();
        pool.push(c(10, 1, "Rock"));
        pool.extend((11..=13).map(|n| c(n, 9, "Polka")));
        assert_eq!(plan_weekly(&pool, NOW, 1).unwrap().track_ids.len(), 4);
        // Three left to pick from: hidden.
        let pool: Vec<Cand> = (1..=3).map(|n| c(n, n, "Rock")).collect();
        assert!(plan_weekly(&pool, NOW, 1).is_none());
        assert!(plan_weekly(&[], NOW, 1).is_none());
        // Everything heard lately: nothing to pick.
        let pool: Vec<Cand> = (1..=8).map(|n| played(c(n, 1, "Rock"), 5, 3)).collect();
        assert!(plan_weekly(&pool, NOW, 1).is_none());
    }

    #[test]
    fn the_week_index_turns_over_on_monday() {
        // 2026-12-04 is a Friday; Sunday 12-06 is the same week, Monday 12-07 the next.
        let fri = 1_796_342_400_000_i64 / DAY_MS * DAY_MS; // 2026-12-04 00:00 UTC
        assert_eq!(week_index(fri), week_index(fri + 2 * DAY_MS + 86_399_000));
        assert_eq!(week_index(fri) + 1, week_index(fri + 3 * DAY_MS));
        assert_eq!(week_index(fri), week_index(fri - 4 * DAY_MS));
    }
}
