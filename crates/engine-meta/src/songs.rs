//! Songs outside the library: the charts, the most heard songs of an artist, a search for songs
//! and who is heard by the same people. ListenBrainz (public statistics, no account) says how much
//! something is heard, MusicBrainz what it is, who is on it and which single or album brings it.
//!
//! Rules kept here: fixed hosts over https, one ListenBrainz call a second, a User-Agent that names
//! the program, capped answers. Every answer is kept as a file. A young one is given as it is, an old
//! one at once while the new one is fetched behind it, and after a failed ask nothing goes out for a
//! while. Ids of artists and songs, the words of a search and the name of an artist without an id leave
//! the server, never the title of a song or an album somebody has.
//!
//! ListenBrainz asks for an account where it lists the songs of one artist by itself; that list is not
//! used. The songs come from MusicBrainz, and the public count of each song puts them in order.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use engine_domain::music_requests::{
    CatalogAnswer, ChartRange, KnownBy, MusicArtistHit, OutPerson, OutSong, SongCatalog,
    SongRelease, SongsSoFar, song_key,
};
use engine_domain::outside_match::{names_a_version, version_of};
use engine_domain::{EngineError, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};
use tokio::sync::watch;

use crate::artist_pictures::{JSON_BYTES, WIKIDATA_HOST, get_checked, host_allowed, is_qid};
use crate::listenbrainz::LB_HOST;
use crate::mb_line::{Rank, Urgency};
use crate::musicbrainz::{
    MB_HOST, MbError, MusicBrainzClient, is_uuid, non_empty, norm, plain_words, recordings_url,
    year_of,
};
use crate::stock::{Stock, store};
use crate::tmdb::Limiter;

/// The data sets ListenBrainz offers for use in other programs.
pub const LB_LABS_HOST: &str = "labs.api.listenbrainz.org";
/// ListenBrainz wants to know whom to write to.
const USER_AGENT: &str = concat!(
    "Swiftly-Engine/",
    env!("CARGO_PKG_VERSION"),
    " ( https://swiftlyplayer.com )"
);
const SIMILAR_BY: &str =
    "session_based_days_7500_session_300_contribution_5_threshold_10_limit_100_filter_True_skip_30";
const MAX_BYTES: usize = 5 * 1024 * 1024;

const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;
const CHART_TTL: u64 = DAY;
const LONG_CHART_TTL: u64 = 14 * DAY;
const POPULAR_TTL: u64 = 7 * DAY;
const SIMILAR_TTL: u64 = 28 * DAY;
const SONG_TTL: u64 = 28 * DAY;
/// What was only half answered is asked for again after this.
const HALF_TTL: u64 = HOUR;
/// After a failed ask the same thing is left alone for this long.
const COOL: Duration = Duration::from_secs(15 * 60);
/// So long somebody waits for a first answer; the ask itself goes on.
const PATIENCE: Duration = Duration::from_secs(12);
const A_MOMENT: Duration = Duration::from_secs(120);
/// Each song has a file of about a kilobyte, and the artists of a large library ten songs each.
const FILES_MAX: usize = 20_000;

/// How many songs a chart has, and how many of them may be by one artist: the fans of one band
/// would fill it otherwise.
const CHART: usize = 50;
const PER_ARTIST: usize = 2;
/// Of how many of the first songs and artists the bands are looked up.
const TOP: usize = 100;
const MEMBERS: &str = "members";
const MEMBER_TTL: u64 = 28 * DAY;
const POPULAR: usize = 10;
/// Of so many singles and albums ListenBrainz is asked for the song of the same name.
const SINGLES: usize = 12;
const ALBUMS: usize = 3;
/// The first list is no longer waited for after this.
const QUICK: Duration = Duration::from_secs(15);
/// So long the questions for the titles may take together once there is something to show.
const ASKING: Duration = Duration::from_millis(1200);
const SIMILAR: usize = 30;
const FOUND: usize = 10;
/// What this week counts beside all the years.
const NOW_COUNTS: u64 = 20;
/// What people mean by a few words hardly changes from day to day.
const FIND_TTL: Duration = Duration::from_secs(24 * 3600);
/// How long a search remembers which release brings a song.
const WAYS_TTL: Duration = Duration::from_secs(15 * 60);
const FIND_MAX: usize = 256;
/// Release groups kept per song.
const GROUPS: usize = 40;
/// People of one name that are told apart; of more nobody can be sure.
const NAMESAKES: usize = 5;
const PERSON_TTL: u64 = 28 * DAY;

/// Why there is no answer, and how long nobody should ask again.
#[derive(Debug, Clone, Copy)]
struct Miss(Option<Duration>);

impl From<MbError> for Miss {
    fn from(e: MbError) -> Self {
        // MusicBrainz is busy for seconds, not for a quarter of an hour.
        Miss(match e {
            MbError::RateLimited(after) => {
                Some(Duration::from_secs(after.unwrap_or(30).clamp(5, 3600)))
            }
            // A line that broke is mostly there again soon.
            MbError::Network => Some(Duration::from_secs(30)),
            _ => None,
        })
    }
}

type Got<V> = std::result::Result<V, Miss>;

#[derive(Serialize, Deserialize)]
struct Kept<V> {
    /// Unix seconds it is good until.
    until: u64,
    data: V,
}

/// One line of the public statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heard {
    pub mbid: Option<String>,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub count: u64,
    /// A release with this song whose cover the Cover Art Archive has.
    #[serde(default)]
    pub cover: Option<String>,
}

type Lanes = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
type Memory<V> = Mutex<HashMap<String, (Instant, V)>>;

struct Inner<T> {
    transport: T,
    mb: MusicBrainzClient<T>,
    limiter: Limiter,
    /// ListenBrainz allows thirty questions in ten seconds and says so with every answer.
    gate: search::Gate,
    /// Its data sets name no limit.
    labs_gate: search::Gate,
    dir: PathBuf,
    lanes: Lanes,
    /// Until when a key, or all of ListenBrainz (`""`), is left alone.
    cool: Mutex<HashMap<String, Instant>>,
    /// What is being fetched, and how urgent it is.
    running: Mutex<HashMap<String, Rank>>,
    /// The first songs of an artist whose others are still being read.
    early: Mutex<HashMap<String, watch::Sender<Option<Vec<OutSong>>>>>,
    found: Stock<Vec<OutSong>>,
    /// What a search found while a source was missing.
    halves: Memory<Vec<OutSong>>,
    /// The searches under way.
    looking: search::Looking,
    /// Which release brings a song, as a search said it.
    ways: Memory<OutSong>,
    /// Ask who is similar at all: see [`Songs::with_similar`].
    similar: bool,
}

/// See the module. Cheap to clone.
pub struct Songs<T>(Arc<Inner<T>>);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn external() -> EngineError {
    EngineError::External {
        provider: "listenbrainz".into(),
    }
}

fn lock<V>(m: &Mutex<V>) -> std::sync::MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads `/1/stats/sitewide/recordings`.
pub fn parse_heard(v: &Value) -> Option<Vec<Heard>> {
    Some(
        v["payload"]["recordings"]
            .as_array()?
            .iter()
            .filter_map(|x| {
                Some(Heard {
                    mbid: uuid(&x["recording_mbid"]),
                    title: name(&x["track_name"])?,
                    artist: name(&x["artist_name"])?,
                    artists: x["artist_mbids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(uuid)
                        .collect(),
                    count: x["listen_count"].as_u64().unwrap_or(0),
                    cover: uuid(&x["caa_release_mbid"]).filter(|_| !x["caa_id"].is_null()),
                })
            })
            .collect(),
    )
}

fn uuid(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|i| is_uuid(i))
        .map(str::to_ascii_lowercase)
}

fn name(v: &Value) -> Option<String> {
    non_empty(v).filter(|n| n.chars().count() <= 300 && !n.chars().any(char::is_control))
}

/// Which release brings the song: a single before an EP before an album; plain ones before
/// soundtracks, and everything before a sampler, a live album or remixes.
pub fn pick_release(rec: &Value) -> Option<SongRelease> {
    let title = song_key(rec["title"].as_str().unwrap_or_default());
    rec["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let g = &r["release-group"];
            let kind = g["primary-type"].as_str();
            let other = g["secondary-types"].as_array().map_or(0, |l| {
                l.iter()
                    .map(|t| if t == "Soundtrack" { 1 } else { 2 })
                    .max()
                    .unwrap_or(0)
            });
            let sampler = r["artist-credit"][0]["name"] == "Various Artists";
            let named = name(&g["title"]).or_else(|| name(&r["title"]))?;
            let date = r["date"].as_str().filter(|d| !d.is_empty());
            let grade = match r["status"].as_str() {
                Some(s) if s != "Official" => 3,
                _ if sampler => 2,
                _ => other,
            };
            let order = (
                grade,
                match kind {
                    Some("Single") => 0,
                    Some("EP") => 1,
                    Some("Album") => 2,
                    _ => 3,
                },
                song_key(&named) != title,
                date.unwrap_or("9999").to_owned(),
            );
            Some((
                order,
                SongRelease {
                    mbid: uuid(&g["id"])?,
                    title: named,
                    primary_type: kind.map(str::to_owned),
                    year: year_of(date),
                    grade,
                },
            ))
        })
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r)
}

/// How good a release is as the way to a song; lower is better. The plain official one comes first,
/// then the smaller one.
fn way(r: Option<&SongRelease>) -> (u8, u8) {
    let Some(r) = r else { return (u8::MAX, 0) };
    let kind = match r.primary_type.as_deref() {
        Some("Single") => 0,
        Some("EP") => 1,
        Some("Album") => 2,
        _ => 3,
    };
    (r.grade, kind)
}

/// Every release group a recording is on.
fn groups(rec: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    rec["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| uuid(&r["release-group"]["id"]))
        .filter(|g| seen.insert(g.clone()))
        .take(GROUPS)
        .collect()
}

/// Two recordings of one song: `a` keeps the better way to it and knows the releases of both.
fn joined(a: &mut OutSong, b: &OutSong) {
    if way(b.on.as_ref()) < way(a.on.as_ref()) {
        a.on.clone_from(&b.on);
    }
    if a.cover.is_none() {
        a.cover.clone_from(&b.cover);
    }
    if a.album.is_none() {
        a.album.clone_from(&b.album);
    }
    for g in &b.also {
        if !a.also.contains(g) && a.also.len() < GROUPS {
            a.also.push(g.clone());
        }
    }
}

/// One recording as MusicBrainz tells it, with everybody on it.
pub fn parse_song(x: &Value) -> Option<OutSong> {
    let artists: Vec<OutPerson> = x["artist-credit"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(OutPerson {
                mbid: uuid(&c["artist"]["id"]),
                name: name(&c["name"]).or_else(|| name(&c["artist"]["name"]))?,
            })
        })
        .collect();
    Some(OutSong {
        mbid: uuid(&x["id"])?,
        title: name(&x["title"])?,
        artists,
        duration_ms: x["length"].as_u64().filter(|l| *l > 0),
        on: pick_release(x),
        also: groups(x),
        album: original_album(x),
        cover: None,
    })
}

/// The first official studio album a recording is on.
fn original_album(rec: &Value) -> Option<String> {
    let all = rec["releases"].as_array().into_iter().flatten();
    all.filter(|r| {
        let g = &r["release-group"];
        g["primary-type"] == "Album"
            && g["secondary-types"].as_array().is_none_or(Vec::is_empty)
            && r["status"].as_str().is_none_or(|s| s == "Official")
            && r["artist-credit"][0]["name"] != "Various Artists"
    })
    .filter_map(|r| {
        let date = r["date"].as_str().filter(|d| !d.is_empty());
        Some((date.unwrap_or("9999"), uuid(&r["release-group"]["id"])?))
    })
    .min()
    .map(|(_, id)| id)
}

/// Songs with their counts, each song once. `heard` are lines of the public statistics about the
/// same people: they know songs the list may miss, and count what is one song together. An instrumental, a live take, a
/// remix and the like are left out when the song itself is there; `versions` are recordings that are one without their
/// title saying so.
fn in_order(
    list: Vec<(OutSong, u64)>,
    heard: &[(Heard, u64)],
    versions: &HashSet<String>,
) -> Vec<OutSong> {
    let version = |title: &str, mbid: Option<&String>| {
        version_of(title).or_else(|| {
            mbid.is_some_and(|m| versions.contains(m))
                .then(|| song_key(title))
        })
    };
    let itself: HashSet<String> = list
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(s, _)| (&*s.title, Some(&s.mbid)))
        .chain(heard.iter().map(|(h, _)| (&*h.title, h.mbid.as_ref())))
        .filter(|(t, m)| version(t, *m).is_none())
        .map(|(t, _)| song_key(t))
        .collect();
    // What counts as one song; `None`: a version of one that is there.
    let key = |title: &str, mbid: Option<&String>| match version(title, mbid) {
        Some(of) => (!itself.contains(&of)).then_some(of),
        None => Some(song_key(title)),
    };
    struct One {
        song: OutSong,
        best: u64,
        all: u64,
        stat: u64,
    }
    let mut by: HashMap<String, One> = HashMap::new();
    let mut order = Vec::new();
    for (song, n) in list {
        let Some(k) = key(&song.title, Some(&song.mbid)) else {
            continue;
        };
        match by.get_mut(&k) {
            Some(o) => {
                o.all += n;
                let mut other = song;
                if n > o.best {
                    o.best = n;
                    std::mem::swap(&mut o.song, &mut other);
                }
                joined(&mut o.song, &other);
            }
            None => {
                order.push(k.clone());
                by.insert(
                    k,
                    One {
                        song,
                        best: n,
                        all: n,
                        stat: 0,
                    },
                );
            }
        }
    }
    for (h, weight) in heard {
        let Some(k) = key(&h.title, h.mbid.as_ref()) else {
            continue;
        };
        let n = h.count.saturating_mul(*weight);
        match by.get_mut(&k) {
            Some(o) => o.stat += n,
            None => {
                let Some(mbid) = h.mbid.clone() else { continue };
                order.push(k.clone());
                by.insert(
                    k,
                    One {
                        song: OutSong {
                            mbid,
                            title: h.title.clone(),
                            artists: people(h),
                            duration_ms: None,
                            on: None,
                            also: Vec::new(),
                            album: None,
                            cover: h.cover.clone(),
                        },
                        best: 0,
                        all: 0,
                        stat: n,
                    },
                );
            }
        }
    }
    let mut out: Vec<One> = order.iter().filter_map(|k| by.remove(k)).collect();
    out.retain(|o| o.all > 0 || o.stat > 0);
    out.sort_by_key(|o| std::cmp::Reverse(o.all.max(o.stat)));
    out.into_iter().map(|o| o.song).collect()
}

/// The people of a statistics line. Several ids and one joined name do not say who is who.
fn people(h: &Heard) -> Vec<OutPerson> {
    vec![OutPerson {
        mbid: match h.artists.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        },
        name: h.artist.clone(),
    }]
}

/// Per recording: how often it was ever heard, and by how many people.
type Fans = HashMap<String, (u64, u64)>;

/// How often one person plays each of these recordings. A new one nobody counted yet is played like
/// the others of its artists, one by nobody known like the usual song.
struct PerPerson {
    songs: HashMap<String, f64>,
    artists: HashMap<String, f64>,
    usual: f64,
}

impl PerPerson {
    fn of(heard: &[Heard], fans: &Fans) -> Self {
        let mut one = PerPerson {
            songs: HashMap::new(),
            artists: HashMap::new(),
            usual: 1.0,
        };
        let mut all = Vec::new();
        for h in heard {
            let Some((id, (plays, people))) =
                h.mbid.as_ref().and_then(|m| Some((m, *fans.get(m)?)))
            else {
                continue;
            };
            if plays == 0 || people == 0 {
                continue;
            }
            let n = plays as f64 / people as f64;
            all.push(n);
            one.songs.insert(id.clone(), n);
            for a in &h.artists {
                let most = one.artists.entry(a.clone()).or_insert(n);
                *most = most.max(n);
            }
        }
        all.sort_by(f64::total_cmp);
        if let Some(mid) = all.get(all.len() / 2) {
            one.usual = *mid;
        }
        one
    }

    fn plays(&self, h: &Heard) -> f64 {
        let known = h.mbid.as_ref().and_then(|m| self.songs.get(m)).copied();
        let theirs = || {
            let all = h.artists.iter().filter_map(|a| self.artists.get(a));
            all.copied().max_by(f64::total_cmp)
        };
        known.or_else(theirs).unwrap_or(self.usual)
    }
}

/// A song of the statistics: whose it is, how many people heard it about, and one of its lines.
struct Ranked<'a> {
    who: String,
    people: f64,
    heard: &'a Heard,
}

/// Each song once, by an estimate of how many people heard it. ListenBrainz counts plays only, and the fans of one
/// band play a song a hundred times a week: the plays are divided by how often one person plays it.
fn ranked<'a>(heard: &'a [Heard], fans: &Fans) -> Vec<Ranked<'a>> {
    let each = PerPerson::of(heard, fans);
    let first = |h: &Heard| h.artists.first().cloned();
    // A line without ids belongs to the line of the same song that has them.
    let mut known: HashMap<(String, String), String> = HashMap::new();
    for h in heard {
        if let Some(a) = first(h) {
            known
                .entry((norm(&h.artist), song_key(&h.title)))
                .or_insert(a);
        }
    }
    let mut sum: HashMap<(String, String), (f64, Option<&Heard>)> = HashMap::new();
    let mut order = Vec::new();
    for h in heard {
        let who = first(h)
            .or_else(|| known.get(&(norm(&h.artist), song_key(&h.title))).cloned())
            .unwrap_or_else(|| norm(&h.artist));
        let k = (who, song_key(&h.title));
        let e = sum.entry(k.clone()).or_insert_with(|| {
            order.push(k);
            (0.0, None)
        });
        e.0 += h.count as f64 / each.plays(h);
        // The line with a cover speaks for the song, of several the one that is heard most.
        if h.mbid.is_some() && e.1.is_none_or(|o| o.cover.is_none() && h.cover.is_some()) {
            e.1 = Some(h);
        }
    }
    let mut lines: Vec<_> = order
        .into_iter()
        .filter_map(|k| {
            let (people, heard) = sum.remove(&k)?;
            Some(Ranked {
                who: k.0,
                people,
                heard: heard?,
            })
        })
        .collect();
    lines.sort_by(|a, b| b.people.total_cmp(&a.people));
    lines
}

/// The chart: one line per song, at most [`PER_ARTIST`] by the same artist. `bands` leads from
/// somebody to the band they play in: all of them count as one.
pub fn chart_of(
    heard: &[Heard],
    fans: &HashMap<String, (u64, u64)>,
    bands: &HashMap<String, String>,
) -> Vec<OutSong> {
    let mut per: HashMap<String, usize> = HashMap::new();
    ranked(heard, fans)
        .into_iter()
        .filter(|l| {
            let mut whose = HashSet::from([bands.get(&l.who).unwrap_or(&l.who)]);
            whose.extend(l.heard.artists.iter().filter_map(|a| bands.get(a)));
            let free = whose
                .iter()
                .all(|w| per.get(*w).is_none_or(|n| *n < PER_ARTIST));
            if free {
                for w in whose {
                    *per.entry(w.clone()).or_default() += 1;
                }
            }
            free
        })
        .take(CHART)
        .filter_map(|l| {
            Some(OutSong {
                mbid: l.heard.mbid.clone()?,
                title: l.heard.title.clone(),
                artists: people(l.heard),
                duration_ms: None,
                on: None,
                also: Vec::new(),
                album: None,
                cover: l.heard.cover.clone(),
            })
        })
        .collect()
}

/// Somebody at Wikidata: their entry there and the bands they play in now.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Member {
    until: u64,
    entry: Option<String>,
    of: Vec<String>,
}

/// The entry an artist's links name.
fn entry_of(x: &Value) -> Option<String> {
    let link = x["rels"]["wikidata"].as_str()?;
    let q = link.trim_end_matches('/').rsplit('/').next()?;
    is_qid(q).then(|| q.to_owned())
}

/// The groups somebody is a member of (`P463`) and has not left (`P582`).
fn groups_of(entity: &Value) -> Vec<String> {
    entity["claims"]["P463"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["rank"] != "deprecated" && c["qualifiers"]["P582"].is_null())
        .filter_map(|c| c["mainsnak"]["datavalue"]["value"]["id"].as_str())
        .map(str::to_owned)
        .collect()
}

impl<T: HttpTransport + Clone + 'static> Songs<T> {
    pub fn new(transport: T, dir: PathBuf) -> Self {
        let mb = MusicBrainzClient::new(transport.clone());
        Self::with(transport, mb, dir, 1)
    }

    /// Whether somebody similar is asked for at the Labs address. ListenBrainz states no terms for it, so
    /// it is off until the owner of the server switches it on.
    #[must_use]
    pub fn with_similar(mut self, on: bool) -> Self {
        if let Some(i) = Arc::get_mut(&mut self.0) {
            i.similar = on;
        }
        self
    }

    /// `per_second` above 1 is for tests only.
    #[doc(hidden)]
    pub fn with_rate(transport: T, dir: PathBuf, per_second: u32) -> Self {
        let mb = MusicBrainzClient::with_rate(transport.clone(), per_second);
        Self::with(transport, mb, dir, per_second)
    }

    fn with(transport: T, mb: MusicBrainzClient<T>, dir: PathBuf, per_second: u32) -> Self {
        Songs(Arc::new(Inner {
            transport,
            mb,
            limiter: Limiter::new(per_second),
            gate: search::Gate::new(per_second * 20, Duration::from_secs(10)),
            labs_gate: search::Gate::new(per_second * 30, Duration::from_secs(10)),
            found: Stock::within(FIND_TTL, dir.join("found")),
            halves: Mutex::default(),
            looking: Mutex::default(),
            dir,
            lanes: Mutex::default(),
            cool: Mutex::default(),
            running: Mutex::default(),
            early: Mutex::default(),
            ways: Mutex::default(),
            similar: false,
        }))
    }
}

impl<T: HttpTransport + 'static> Inner<T> {
    /// How long this is still left alone.
    fn resting(&self, key: &str) -> Option<Duration> {
        let c = lock(&self.cool);
        c.get(key)?
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    }

    #[cfg(test)]
    fn cooling(&self, key: &str) -> bool {
        self.resting(key).is_some()
    }

    fn leave_alone(&self, key: &str, how_long: Duration) {
        let now = Instant::now();
        let mut c = lock(&self.cool);
        c.retain(|_, t| *t > now);
        c.insert(key.to_owned(), now + how_long);
    }

    fn lane(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut l = lock(&self.lanes);
        if l.len() > 500 {
            l.retain(|_, m| Arc::strong_count(m) > 1);
        }
        Arc::clone(l.entry(key.to_owned()).or_default())
    }

    async fn read<V: DeserializeOwned + Send + 'static>(&self, key: &str) -> Option<Kept<V>> {
        let path = self.dir.join(format!("{key}.json"));
        tokio::task::spawn_blocking(move || serde_json::from_slice(&std::fs::read(path).ok()?).ok())
            .await
            .ok()
            .flatten()
    }

    async fn write<V: Serialize>(&self, key: &str, until: u64, data: &V) {
        let Ok(bytes) = serde_json::to_vec(&Kept { until, data }) else {
            return;
        };
        let (dir, key) = (self.dir.clone(), key.to_owned());
        let _ = tokio::task::spawn_blocking(move || store(&dir, &key, &bytes, FILES_MAX)).await;
    }

    /// A ListenBrainz answer; `None` when it has nothing yet (204).
    async fn ask(&self, req: HttpRequest) -> Got<Option<Value>> {
        // Gone or too busy: what it is asked does not matter then.
        if let Some(left) = self.resting("") {
            return Err(Miss(Some(left)));
        }
        let host = req.url.host_str().unwrap_or_default().to_owned();
        if host == LB_LABS_HOST {
            self.labs_gate.wait().await;
        } else {
            self.gate.wait().await;
        }
        let mut req = req;
        req.set_header("User-Agent", USER_AGENT);
        req.set_header("Accept", "application/json");
        req.timeout = Some(Duration::from_secs(20));
        let resp = self.transport.send(req).await.map_err(|_| Miss(None))?;
        if resp
            .url
            .as_ref()
            .is_some_and(|u| u.host_str() != Some(&*host) || u.scheme() != "https")
        {
            return Err(Miss(None));
        }
        match resp.status {
            204 => return Ok(None),
            200..=299 => {}
            429 => {
                let after = resp
                    .header("x-ratelimit-reset-in")
                    .or_else(|| resp.header("retry-after"))
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(60);
                let wait = Duration::from_secs(after.clamp(1, HOUR));
                self.leave_alone("", wait);
                return Err(Miss(Some(wait)));
            }
            503 => {
                let after = resp.header("retry-after");
                let after = after.and_then(|v| v.trim().parse::<u64>().ok());
                let wait = after.map_or(COOL, |s| Duration::from_secs(s.clamp(5, HOUR)));
                return Err(Miss(Some(wait)));
            }
            // It wants an account for this one now: once a day is enough to look whether it still does.
            401 | 403 => return Err(Miss(Some(Duration::from_secs(DAY)))),
            _ => return Err(Miss(None)),
        }
        if resp.body.len() > MAX_BYTES {
            return Err(Miss(None));
        }
        // A page that wants to see a browser instead of an answer: programs are not wanted right now. That is a
        // no, so nobody asks again for a while, and nothing here tries to get past it.
        let page = resp.header("content-type");
        if page.is_some_and(|t| t.starts_with("text/html")) {
            self.leave_alone("", COOL);
            return Err(Miss(Some(COOL)));
        }
        serde_json::from_slice(&resp.body)
            .map(Some)
            .map_err(|_| Miss(None))
    }

    async fn sitewide(&self, range: ChartRange) -> Got<Vec<Heard>> {
        let mut url = address(LB_HOST, "/1/stats/sitewide/recordings")?;
        url.query_pairs_mut()
            .append_pair("range", range.as_str())
            .append_pair("count", "1000");
        match self.ask(HttpRequest::new(Method::Get, url)).await? {
            None => Ok(Vec::new()),
            Some(v) => parse_heard(&v).ok_or(Miss(None)),
        }
    }

    /// How often each recording was heard; those nobody heard are left out.
    async fn counts(&self, ids: &[String]) -> Got<HashMap<String, u64>> {
        let all = self.fans(ids).await?;
        Ok(all.into_iter().map(|(id, (n, _))| (id, n)).collect())
    }

    /// The same with how many people heard it (0: not said).
    async fn fans(&self, ids: &[String]) -> Got<Fans> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut req = HttpRequest::new(Method::Post, address(LB_HOST, "/1/popularity/recording")?);
        req.set_header("Content-Type", "application/json");
        let ids = &ids[..ids.len().min(1000)];
        req.body = Some(json!({ "recording_mbids": ids }).to_string().into_bytes());
        let v = self.ask(req).await?.unwrap_or_default();
        Ok(v.as_array()
            .ok_or(Miss(None))?
            .iter()
            .filter_map(|x| {
                Some((
                    uuid(&x["recording_mbid"])?,
                    (
                        x["total_listen_count"].as_u64()?,
                        x["total_user_count"].as_u64().unwrap_or(0),
                    ),
                ))
            })
            .collect())
    }

    /// Who of the people at the top plays in a band that is there as well, as artist to band, and
    /// whether everybody could be looked up. ListenBrainz knows their entry at Wikidata, and that one
    /// their band; both are kept.
    async fn bands(&self, heard: &[Heard], fans: &Fans) -> (HashMap<String, String>, bool) {
        let mut seen = HashSet::new();
        let top = ranked(heard, fans);
        let top = top.iter().take(TOP).map(|l| l.heard);
        let who: Vec<&String> = heard
            .iter()
            .take(TOP / 2)
            .chain(top)
            .flat_map(|h| &h.artists)
            .filter(|a| seen.insert(*a))
            .take(TOP)
            .collect();
        let mut known: HashMap<String, Member> = self
            .read(MEMBERS)
            .await
            .map(|k: Kept<HashMap<String, Member>>| k.data)
            .unwrap_or_default();
        known.retain(|_, m| m.until > now());
        let open: Vec<&str> = who
            .iter()
            .filter(|a| !known.contains_key(**a))
            .map(|a| a.as_str())
            .collect();
        let whole = self.look_up_members(&open, &mut known).await.is_ok();
        if !open.is_empty() {
            self.write(MEMBERS, now() + MEMBER_TTL, &known).await;
        }
        let by_entry: HashMap<&str, &String> = who
            .iter()
            .filter_map(|a| Some((known.get(*a)?.entry.as_deref()?, *a)))
            .collect();
        let bands = who
            .iter()
            .filter_map(|a| {
                let of = &known.get(*a)?.of;
                let band = of.iter().find_map(|g| by_entry.get(g.as_str()))?;
                Some(((*a).clone(), (*band).clone()))
            })
            .collect();
        (bands, whole)
    }

    async fn look_up_members(&self, open: &[&str], known: &mut HashMap<String, Member>) -> Got<()> {
        for some in open.chunks(50) {
            let mut url = address(LB_HOST, "/1/metadata/artist/")?;
            url.query_pairs_mut()
                .append_pair("artist_mbids", &some.join(","));
            let v = self.ask(HttpRequest::new(Method::Get, url)).await?;
            let v = v.unwrap_or_default();
            let entries: HashMap<String, String> = v
                .as_array()
                .ok_or(Miss(None))?
                .iter()
                .filter_map(|x| Some((uuid(&x["artist_mbid"])?, entry_of(x)?)))
                .collect();
            let until = now() + MEMBER_TTL;
            for a in some.iter().filter(|a| !entries.contains_key(**a)) {
                known.insert(
                    (*a).to_owned(),
                    Member {
                        until,
                        ..Member::default()
                    },
                );
            }
            let entries: Vec<_> = entries.into_iter().collect();
            // A star's entry is large, twenty of them are nearly all that is read in one go.
            for few in entries.chunks(10) {
                let ids: Vec<&str> = few.iter().map(|(_, q)| q.as_str()).collect();
                let mut url = address(WIKIDATA_HOST, "/w/api.php")?;
                url.query_pairs_mut()
                    .append_pair("action", "wbgetentities")
                    .append_pair("ids", &ids.join("|"))
                    .append_pair("props", "claims")
                    .append_pair("format", "json");
                self.limiter.wait().await;
                let body = get_checked(
                    &self.transport,
                    url,
                    "application/json",
                    JSON_BYTES,
                    host_allowed,
                )
                .await
                .map_err(|_| Miss(None))?
                .ok_or(Miss(None))?;
                let v: Value = serde_json::from_slice(&body).map_err(|_| Miss(None))?;
                if !v["entities"].is_object() {
                    return Err(Miss(None));
                }
                for (a, q) in few {
                    known.insert(
                        a.clone(),
                        Member {
                            until,
                            of: groups_of(&v["entities"][q]),
                            entry: Some(q.clone()),
                        },
                    );
                }
            }
        }
        Ok(())
    }

    async fn chart_now(
        self: Arc<Self>,
        range: ChartRange,
        rank: Rank,
    ) -> Got<(Vec<OutSong>, bool)> {
        let heard = Songs(Arc::clone(&self))
            .stats(range, Urgency::Search)
            .await
            .map_err(missed)?;
        let mut seen = HashSet::new();
        let ids: Vec<String> = heard
            .iter()
            .filter_map(|h| h.mbid.clone())
            .filter(|m| seen.insert(m.clone()))
            .collect();
        // Without the people the plays have to do for an hour.
        let fans = self.fans(&ids).await;
        let counted = fans.is_ok();
        let fans = fans.unwrap_or_default();
        let (bands, told) = self.bands(&heard, &fans).await;
        let mut list = chart_of(&heard, &fans, &bands);
        let whole = self.look_up(&mut list, &rank).await && counted && told && !list.is_empty();
        self.agree_all(&mut list).await;
        Ok((list, whole))
    }

    /// One page of a MusicBrainz search for recordings. `words`: as somebody typed them, not a query.
    async fn recordings(
        &self,
        query: &str,
        offset: usize,
        words: bool,
        rank: &Rank,
    ) -> Got<Recordings> {
        let url = recordings_url(query, offset, words).map_err(|_| Miss(None))?;
        let v = self.mb.get_json_patient(url, MAX_BYTES, rank).await?;
        let all = || v["recordings"].as_array().into_iter().flatten();
        let count = v["count"].as_u64().unwrap_or(0);
        let (songs, facts) = all()
            .filter_map(|x| Some((parse_song(x)?, Facts::of(x))))
            .unzip();
        Ok(Recordings {
            songs,
            facts,
            all: usize::try_from(count).unwrap_or(usize::MAX),
            versions: all()
                .filter(|x| x["disambiguation"].as_str().is_some_and(names_a_version))
                .filter_map(|x| uuid(&x["id"]))
                .collect(),
        })
    }

    async fn popular_now(self: Arc<Self>, artist: String, rank: Rank) -> Got<(Vec<OutSong>, bool)> {
        let all = Arc::clone(&self).popular_songs(&artist, rank).await;
        // The first ones have had their time.
        lock(&self.early).remove(&artist);
        all
    }

    async fn popular_songs(
        self: Arc<Self>,
        artist: &String,
        rank: Rank,
    ) -> Got<(Vec<OutSong>, bool)> {
        // ListenBrainz has a first list within a second or two, whether MusicBrainz is busy or not.
        let quick = tokio::time::timeout(QUICK, Arc::clone(&self).known_by_singles(artist)).await;
        let quick = quick.ok().and_then(Got::ok).unwrap_or_default();
        let mut songs: Vec<OutSong> = quick.iter().map(|(s, _)| s.clone()).collect();
        let mut versions = HashSet::new();
        let mut seen: HashSet<String> = songs.iter().map(|s| s.mbid.clone()).collect();
        self.show_early(artist, in_order(quick, &[], &versions));
        let mut whole = true;
        // What is on a single and on an album first: nearly all songs people know of somebody are, and few
        // others. Then the singles. A song that is also on a sampler says so, therefore only live albums
        // can be left out by asking.
        'all: for kind in [
            "primarytype:single AND primarytype:album",
            "primarytype:single",
            "primarytype:album AND NOT secondarytype:live",
        ] {
            let q = format!("arid:{artist} AND status:official AND {kind}"); // lint-security: allow SEC-55 a search at MusicBrainz, no SQL
            for offset in [0, 100] {
                match self.recordings(&q, offset, false, &rank).await {
                    Ok(page) => {
                        versions.extend(page.versions);
                        let new = page.songs.into_iter();
                        songs.extend(new.filter(|s| seen.insert(s.mbid.clone())));
                        if offset == 0 && !songs.is_empty() {
                            rank.first_part_is_there();
                            self.tell_early(artist, &songs, &versions).await;
                        }
                        if page.all <= offset + 100 {
                            break;
                        }
                    }
                    Err(e) if songs.is_empty() => return Err(e),
                    Err(_) => {
                        whole = false;
                        break 'all;
                    }
                }
            }
        }
        let ids: Vec<String> = songs.iter().map(|s| s.mbid.clone()).collect();
        let counts = self.counts(&ids).await?;
        // The songs most heard in the world know a famous artist better than two pages of recordings.
        let mut heard = Vec::new();
        for (range, weight) in [(ChartRange::AllTime, 1), (ChartRange::Week, NOW_COUNTS)] {
            let list = Songs(Arc::clone(&self)).stats(range, rank.get()).await;
            whole &= list.is_ok();
            heard.extend(
                list.unwrap_or_default()
                    .into_iter()
                    .filter(|h| h.artists.contains(artist))
                    .map(|h| (h, weight)),
            );
        }
        let mut out = in_order(counted(songs, &counts), &heard, &versions);
        out.truncate(POPULAR);
        self.look_up(&mut out, &rank).await;
        self.agree_all(&mut out).await;
        Ok((out, whole))
    }

    /// The songs of the singles and albums of an artist that are heard most: the songs people know of
    /// somebody mostly had a single. Asks ListenBrainz alone.
    async fn known_by_singles(self: Arc<Self>, artist: &str) -> Got<Vec<(OutSong, u64)>> {
        let mut url = address(LB_HOST, "/1/metadata/artist/")?;
        url.query_pairs_mut()
            .append_pair("artist_mbids", artist)
            .append_pair("inc", "release_group");
        let v = self.ask(HttpRequest::new(Method::Get, url)).await?;
        let v = v.unwrap_or_default();
        let by = name(&v[0]["name"]).ok_or(Miss(None))?;
        let titles = self.heard_titles(&v[0]["release_group"]).await?;
        let mut ids = Vec::new();
        let mut there = HashSet::new();
        let late = tokio::time::Instant::now() + ASKING;
        // A few at a time: somebody who searches meanwhile gets a turn.
        for some in titles.chunks(5) {
            let mut asked = tokio::task::JoinSet::new();
            for title in some {
                let (me, title) = (Arc::clone(&self), title.clone());
                let text = format!("{by} {title}");
                asked.spawn(async move {
                    let same = |t: &str| version_of(t).is_none() && song_key(t) == song_key(&title);
                    let found = me.labs(&text).await.unwrap_or_default().into_iter();
                    found.filter(|(_, t)| same(t)).collect::<Vec<_>>()
                });
            }
            // Late ones are left out, but only when there is something to show.
            while let Some(found) = if ids.is_empty() {
                asked.join_next().await
            } else {
                let next = tokio::time::timeout_at(late, asked.join_next());
                next.await.unwrap_or_default()
            } {
                for (id, title) in found.unwrap_or_default() {
                    there.insert(song_key(&title));
                    ids.push(id);
                }
            }
            if there.len() >= POPULAR || (!ids.is_empty() && tokio::time::Instant::now() >= late) {
                break;
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let hits = self.hits_of(ids).await?.into_iter();
        let theirs = |h: &Hit| {
            let mut by = h.song.artists.iter();
            h.loadable && by.any(|a| a.mbid.as_deref() == Some(artist))
        };
        Ok(hits.filter(theirs).map(|h| (h.song, h.listens)).collect())
    }

    /// The titles of the singles that are heard most, then those of the albums and EPs.
    async fn heard_titles(&self, groups: &Value) -> Got<Vec<String>> {
        let plain = |g: &&Value| {
            g["secondary_types"].as_array().is_none_or(Vec::is_empty)
                && g["name"].as_str().is_some_and(|t| version_of(t).is_none())
        };
        let groups: Vec<&Value> = groups
            .as_array()
            .into_iter()
            .flatten()
            .filter(plain)
            .collect();
        let ids: Vec<String> = groups.iter().filter_map(|g| uuid(&g["mbid"])).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut req = HttpRequest::new(
            Method::Post,
            address(LB_HOST, "/1/popularity/release-group")?,
        );
        req.set_header("Content-Type", "application/json");
        req.body = Some(
            json!({ "release_group_mbids": ids })
                .to_string()
                .into_bytes(),
        );
        let counts = self.ask(req).await?.unwrap_or_default();
        let counts: HashMap<&str, u64> = counts
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some((
                    c["release_group_mbid"].as_str()?,
                    c["total_listen_count"].as_u64()?,
                ))
            })
            .collect();
        // A single with two sides is called after both.
        fn sides(title: &str) -> impl Iterator<Item = &str> {
            title.split(" / ").take(2)
        }
        fn sorted<'a>(all: impl Iterator<Item = (Option<u64>, &'a str)>) -> Vec<&'a str> {
            let mut all: Vec<_> = all.collect();
            all.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            all.into_iter().map(|(_, t)| t).collect()
        }
        // The album of the same name says more about a song than its single, which hardly anybody hears.
        let mut heard: HashMap<String, u64> = HashMap::new();
        for g in &groups {
            let n = g["mbid"].as_str().and_then(|m| counts.get(m));
            for t in sides(g["name"].as_str().unwrap_or_default()) {
                *heard.entry(song_key(t)).or_default() += n.copied().unwrap_or(0);
            }
        }
        let mut seen = HashSet::new();
        let mut titles = Vec::new();
        for (single, most) in [(true, SINGLES), (false, ALBUMS)] {
            let some = || {
                let of = groups.iter().filter(|g| (g["type"] == "Single") == single);
                of.map(|g| {
                    let own = g["mbid"].as_str().and_then(|m| counts.get(m)).copied();
                    (own, g["name"].as_str().unwrap_or_default())
                })
            };
            let by_name = sorted(
                some().flat_map(|(_, n)| sides(n).map(|t| (heard.get(&song_key(t)).copied(), t))),
            );
            let by_own = sorted(some().flat_map(|(own, n)| sides(n).map(move |t| (own, t))));
            // In turns: an album may also be known for other songs than the one it is called after.
            let both = by_name.into_iter().zip(by_own).flat_map(|(a, b)| [a, b]);
            let new = both.filter(|t| seen.insert(song_key(t)));
            titles.extend(new.take(most).map(str::to_owned));
        }
        Ok(titles)
    }

    /// Shows the first songs to whoever waits for them while the others are read.
    async fn tell_early(&self, artist: &str, songs: &[OutSong], versions: &HashSet<String>) {
        // Somebody asked for it, also when they come back for it later.
        if !lock(&self.early)
            .get(artist)
            .is_some_and(|t| t.borrow().is_none())
        {
            return;
        }
        let ids: Vec<String> = songs.iter().map(|s| s.mbid.clone()).collect();
        let Ok(counts) = self.counts(&ids).await else {
            return;
        };
        self.show_early(
            artist,
            in_order(counted(songs.to_vec(), &counts), &[], versions),
        );
    }

    fn show_early(&self, artist: &str, mut first: Vec<OutSong>) {
        first.truncate(POPULAR);
        if let Some(t) = lock(&self.early).get(artist).filter(|_| !first.is_empty()) {
            t.send_replace(Some(first));
        }
    }

    /// Fills in what the statistics do not know: who is on a song and what brings it. One call; what
    /// stays open is looked up when somebody opens the song. `false`: MusicBrainz did not answer.
    async fn look_up(&self, songs: &mut [OutSong], rank: &Rank) -> bool {
        let open: Vec<&str> = songs
            .iter()
            .filter(|s| s.on.is_none())
            .map(|s| s.mbid.as_str())
            .collect();
        if open.is_empty() {
            return true;
        }
        let Ok(Recordings { songs: facts, .. }) = self
            .recordings(&format!("rid:({})", open.join(" OR ")), 0, false, rank)
            .await
        else {
            return false;
        };
        let mut facts: HashMap<String, OutSong> =
            facts.into_iter().map(|s| (s.mbid.clone(), s)).collect();
        for s in songs.iter_mut() {
            if s.on.is_none()
                && let Some(f) = facts.remove(&s.mbid)
            {
                let cover = s.cover.take();
                *s = f;
                s.cover = cover;
            }
        }
        true
    }

    /// A song in a list and the sheet it opens speak of one release: what was said about this
    /// recording first stands. Several recordings are one song in a list, and one of them alone may
    /// know only the album. `true`: said for the first time.
    async fn agree(&self, s: &mut OutSong) -> bool {
        let before = match self
            .read::<Option<OutSong>>(&format!("song-{}", s.mbid))
            .await
        {
            Some(k) if k.until > now() => k.data,
            _ => Self::fresh(&self.ways, &s.mbid),
        };
        if let Some(b) = before.filter(|b| b.on.is_some()) {
            s.on.clone_from(&b.on);
            joined(s, &b);
            return false;
        }
        if s.on.is_some() {
            keep(&self.ways, s.mbid.clone(), s.clone());
        }
        s.on.is_some()
    }

    /// [`Self::agree`] for a list that is kept: what it says is kept as long.
    async fn agree_all(&self, songs: &mut [OutSong]) {
        for s in songs {
            if self.agree(s).await {
                self.write(&format!("song-{}", s.mbid), now() + SONG_TTL, &Some(&*s))
                    .await;
            }
        }
    }

    fn fresh<V: Clone>(m: &Memory<V>, key: &str) -> Option<V> {
        lock(m)
            .get(key)
            .filter(|(at, _)| at.elapsed() < WAYS_TTL)
            .map(|(_, v)| v.clone())
    }

    /// Everybody MusicBrainz knows by exactly this name, and whether that is all of them.
    async fn namesakes(&self, name: &str, rank: &Rank) -> Got<(Vec<String>, bool)> {
        let want = norm(name);
        let mut url = address(MB_HOST, "/ws/2/artist")?;
        url.query_pairs_mut()
            .append_pair(
                "query",
                &format!("artist:{}", crate::musicbrainz::phrase(name)),
            )
            .append_pair("fmt", "json")
            .append_pair("limit", "50");
        let v = self.mb.get_json_patient(url, MAX_BYTES, rank).await?;
        let mut ids: Vec<String> = Vec::new();
        for x in v["artists"].as_array().into_iter().flatten() {
            let named = std::iter::once(&x["name"])
                .chain(
                    x["aliases"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|a| &a["name"]),
                )
                .any(|n| n.as_str().is_some_and(|n| norm(n) == want));
            if let Some(id) = uuid(&x["id"]).filter(|id| named && !ids.contains(id)) {
                ids.push(id);
            }
        }
        let all = ids.len() <= NAMESAKES && !want.is_empty();
        ids.truncate(NAMESAKES);
        Ok((ids, all))
    }

    /// What an artist made: their songs with the length, and the names of the releases those are on.
    async fn made_by(&self, artist: &str, rank: &Rank) -> Got<Made> {
        let mut made = Made::default();
        let mut offset = 0;
        // Two pages: enough to know somebody again, never the whole life of a star.
        while offset < 200 {
            let mut url = address(MB_HOST, "/ws/2/recording")?;
            url.query_pairs_mut()
                .append_pair("query", &format!("arid:{artist}"))
                .append_pair("fmt", "json")
                .append_pair("limit", "100")
                .append_pair("offset", &offset.to_string());
            let v = self.mb.get_json_patient(url, MAX_BYTES, rank).await?;
            for x in v["recordings"].as_array().into_iter().flatten() {
                if let Some(t) = name(&x["title"]) {
                    made.songs
                        .entry(song_key(&t))
                        .or_default()
                        .push(x["length"].as_u64().filter(|l| *l > 0));
                }
                for r in x["releases"].as_array().into_iter().flatten() {
                    if let Some(t) = name(&r["release-group"]["title"]) {
                        made.releases.insert(song_key(&t));
                    }
                }
            }
            offset += 100;
            if v["count"].as_u64().unwrap_or(0) <= offset {
                return Ok(made);
            }
        }
        // More albums than the songs above name.
        let mut url = address(MB_HOST, "/ws/2/release-group")?;
        url.query_pairs_mut()
            .append_pair("artist", artist)
            .append_pair("fmt", "json")
            .append_pair("limit", "100");
        let v = self.mb.get_json_patient(url, MAX_BYTES, rank).await?;
        for g in v["release-groups"].as_array().into_iter().flatten() {
            if let Some(t) = name(&g["title"]) {
                made.releases.insert(song_key(&t));
            }
        }
        Ok(made)
    }

    /// Who of one name made what the library has of them. Two things have to fit and nobody else may
    /// come close; one song is enough only for the one person of that name, with a telling title and
    /// the same length.
    async fn person_now(&self, name: &str, by: &KnownBy, rank: &Rank) -> Got<Option<String>> {
        let (ids, all) = self.namesakes(name, rank).await?;
        let mut fits: Vec<(usize, bool, String)> = Vec::new();
        for id in ids {
            let (n, sure) = self.made_by(&id, rank).await?.fits(by);
            fits.push((n, sure, id));
        }
        fits.sort_by_key(|f| std::cmp::Reverse(f.0));
        let next = fits.get(1).map_or(0, |f| f.0);
        let only = all && fits.len() == 1;
        Ok(fits
            .into_iter()
            .next()
            .filter(|(n, sure, _)| {
                (*n >= 2 && (next == 0 || *n >= next + 2)) || (*n == 1 && only && *sure)
            })
            .map(|f| f.2))
    }

    async fn similar_now(&self, artist: &str) -> Got<Vec<MusicArtistHit>> {
        let mut url = address(LB_LABS_HOST, "/similar-artists/json")?;
        url.query_pairs_mut()
            .append_pair("artist_mbids", artist)
            .append_pair("algorithm", SIMILAR_BY);
        let v = self
            .ask(HttpRequest::new(Method::Get, url))
            .await?
            .unwrap_or_default();
        let mut seen = HashSet::from([artist.to_owned()]);
        Ok(v.as_array()
            .ok_or(Miss(None))?
            .iter()
            .filter_map(|x| {
                Some(MusicArtistHit {
                    mbid: uuid(&x["artist_mbid"])?,
                    name: name(&x["name"])?,
                    disambiguation: name(&x["comment"]),
                    country: None,
                })
            })
            .filter(|a| seen.insert(a.mbid.clone()))
            .take(SIMILAR)
            .collect())
    }

    async fn song_now(&self, id: &str, rank: &Rank) -> Got<Option<OutSong>> {
        let mut url = address(MB_HOST, &format!("/ws/2/recording/{id}"))?;
        url.query_pairs_mut()
            .append_pair("inc", "artist-credits+releases+release-groups")
            .append_pair("fmt", "json");
        match self.mb.get_json_patient(url, MAX_BYTES, rank).await {
            Ok(v) => Ok(parse_song(&v)),
            Err(MbError::NotFound) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The fetching of `key`, as urgent as the one who waits for it most.
    fn run(&self, key: &str, urgency: Urgency) -> Rank {
        let mut all = lock(&self.running);
        let rank = all.entry(key.to_owned()).or_insert_with(|| urgency.into());
        self.mb.raise(rank, urgency);
        rank.clone()
    }
}

/// A page of a search for recordings.
struct Recordings {
    songs: Vec<OutSong>,
    /// One for each of them.
    facts: Vec<Facts>,
    /// How many there are in all.
    all: usize,
    /// Which of them are a live take, a remix and the like, as MusicBrainz notes beside the title.
    versions: HashSet<String>,
}

/// What the releases of a recording say about it.
struct Facts {
    releases: usize,
    /// One of them is official and not a sampler of many artists: Lidarr can load it.
    loadable: bool,
}

impl Facts {
    fn of(rec: &Value) -> Self {
        let all = rec["releases"].as_array().map_or(&[][..], Vec::as_slice);
        let fine = |r: &Value| {
            r["status"].as_str().is_none_or(|s| s == "Official")
                && r["artist-credit"][0]["name"] != "Various Artists"
                && uuid(&r["release-group"]["id"]).is_some()
        };
        Facts {
            releases: all.len(),
            loadable: all.iter().any(fine),
        }
    }
}

fn counted(songs: Vec<OutSong>, counts: &HashMap<String, u64>) -> Vec<(OutSong, u64)> {
    let n = |s: &OutSong| counts.get(&s.mbid).copied().unwrap_or(0);
    songs
        .into_iter()
        .map(|s| (n(&s), s))
        .map(|(n, s)| (s, n))
        .collect()
}

/// What somebody made, by [`song_key`].
#[derive(Default)]
struct Made {
    songs: HashMap<String, Vec<Option<u64>>>,
    releases: HashSet<String>,
}

/// Names that half the world gave to a song or an album.
pub(crate) const COMMON: [&str; 14] = [
    "intro",
    "outro",
    "interlude",
    "skit",
    "prelude",
    "untitled",
    "home",
    "love",
    "greatesthits",
    "bestof",
    "thebestof",
    "live",
    "demo",
    "remixes",
];

impl Made {
    /// How many different things of `by` are theirs, and whether one of them alone tells.
    fn fits(&self, by: &KnownBy) -> (usize, bool) {
        let mut hits = HashSet::new();
        let mut sure = false;
        for (title, long) in &by.songs {
            let key = song_key(title);
            let Some(theirs) = self.songs.get(&key).filter(|_| !COMMON.contains(&&*key)) else {
                continue;
            };
            let apart = theirs
                .iter()
                .filter_map(|t| Some(t.as_ref()?.abs_diff(long.as_ref().copied()?)))
                .min();
            // Without a length on one side the title has to do.
            if apart.is_none_or(|d| d <= 15_000) {
                sure |= apart.is_some_and(|d| d <= 4_000) && title.split_whitespace().count() > 1;
                hits.insert(key);
            }
        }
        for title in &by.albums {
            let key = song_key(title);
            if self.releases.contains(&key) && !COMMON.contains(&&*key) {
                hits.insert(key);
            }
        }
        (hits.len(), sure)
    }
}

fn keep<V>(m: &Memory<V>, key: String, v: V) {
    let mut c = lock(m);
    if c.len() >= FIND_MAX {
        c.clear();
    }
    c.insert(key, (Instant::now(), v));
}

/// A name for a file that does not give away what it is about.
fn mark(parts: &[&str]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in parts.iter().flat_map(|p| p.bytes().chain([0])) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn address(host: &str, path: &str) -> Got<Url> {
    Url::parse(&format!("https://{host}{path}")).map_err(|_| Miss(None))
}

impl<T: HttpTransport + 'static> Songs<T> {
    /// The answer kept for `key`, or the one `make` brings. `make` also says whether it is whole.
    /// An old answer stands, and the new one is fetched when nobody needs the line.
    async fn kept<V, F, Fut>(&self, key: String, ttl: u64, urgency: Urgency, make: F) -> Result<V>
    where
        V: Serialize + DeserializeOwned + Send + Sync + 'static,
        F: FnOnce(Arc<Inner<T>>, Rank) -> Fut + Send + 'static,
        Fut: Future<Output = Got<(V, bool)>> + Send,
    {
        let old = self.0.read::<V>(&key).await;
        if let Some(k) = old {
            if k.until <= now() && self.0.resting(&key).is_none() {
                drop(self.fetch(key, ttl, Urgency::Background, make));
            }
            return Ok(k.data);
        }
        if let Some(left) = self.0.resting(&key) {
            return Err(soon(Miss(Some(left))));
        }
        let job = self.fetch(key, ttl, urgency, make);
        match tokio::time::timeout(PATIENCE, job).await {
            Ok(r) => r.unwrap_or_else(|_| Err(external())),
            Err(_) => Err(EngineError::Busy {
                retry_after: Duration::from_secs(5),
            }),
        }
    }

    /// Fetches on its own: it is finished and kept also when nobody waits any more.
    fn fetch<V, F, Fut>(
        &self,
        key: String,
        ttl: u64,
        urgency: Urgency,
        make: F,
    ) -> tokio::task::JoinHandle<Result<V>>
    where
        V: Serialize + DeserializeOwned + Send + Sync + 'static,
        F: FnOnce(Arc<Inner<T>>, Rank) -> Fut + Send + 'static,
        Fut: Future<Output = Got<(V, bool)>> + Send,
    {
        let me = Arc::clone(&self.0);
        let rank = me.run(&key, urgency);
        tokio::spawn(async move {
            let lane = me.lane(&key);
            let _one = lane.lock().await;
            if let Some(k) = me.read::<V>(&key).await
                && k.until > now()
            {
                return Ok(k.data);
            }
            if let Some(left) = me.resting(&key) {
                return Err(soon(Miss(Some(left))));
            }
            let made = make(Arc::clone(&me), rank).await;
            lock(&me.running).remove(&key);
            match made {
                Ok((v, whole)) => {
                    let good = if whole { ttl } else { ttl.min(HALF_TTL) };
                    me.write(&key, now() + good, &v).await;
                    Ok(v)
                }
                Err(m) => {
                    me.leave_alone(&key, m.0.unwrap_or(COOL));
                    Err(soon(m))
                }
            }
        })
    }

    fn popular_key(artist: &str) -> String {
        format!("popular2-{artist}")
    }

    async fn popular_of(&self, id: String, urgency: Urgency) -> Result<Vec<OutSong>> {
        let key = Self::popular_key(&id);
        self.kept(key, POPULAR_TTL, urgency, move |me, rank| {
            me.popular_now(id, rank)
        })
        .await
    }

    /// Fetches the songs of an artist when there are none or old ones, while nobody else needs the
    /// line. `false`: there was nothing to do.
    pub async fn warm(&self, artist: &str) -> Result<bool> {
        let id = artist.to_ascii_lowercase();
        let key = Self::popular_key(&id);
        let kept = self.0.read::<Vec<OutSong>>(&key).await;
        if !is_uuid(&id) || kept.is_some_and(|k| k.until > now()) || self.0.resting(&key).is_some()
        {
            return Ok(false);
        }
        let make = move |me: Arc<Inner<T>>, rank| me.popular_now(id, rank);
        let job = self.fetch(key, POPULAR_TTL, Urgency::Background, make);
        job.await.unwrap_or_else(|_| Err(external()))?;
        Ok(true)
    }

    async fn stats(&self, range: ChartRange, urgency: Urgency) -> Result<Vec<Heard>> {
        let ttl = match range {
            ChartRange::Week | ChartRange::Month => CHART_TTL,
            _ => LONG_CHART_TTL,
        };
        self.kept(
            format!("heard2-{}", range.as_str()),
            ttl,
            urgency,
            move |me, _| async move {
                let list = me.sitewide(range).await?;
                let some = !list.is_empty();
                Ok((list, some))
            },
        )
        .await
    }

    async fn charts_of(&self, range: ChartRange) -> Result<Vec<OutSong>> {
        let ttl = match range {
            ChartRange::Week | ChartRange::Month => CHART_TTL,
            _ => LONG_CHART_TTL,
        };
        let key = format!("chart2-{}", range.as_str());
        self.kept(key, ttl, Urgency::Search, move |me, rank| {
            me.chart_now(range, rank)
        })
        .await
    }
}

/// When to ask again; nobody waits for more than a moment, longer means away.
fn soon(m: Miss) -> EngineError {
    match m.0 {
        Some(retry_after) if retry_after <= A_MOMENT => EngineError::Busy { retry_after },
        _ => external(),
    }
}

fn missed(e: EngineError) -> Miss {
    Miss(match e {
        EngineError::Busy { retry_after } => Some(retry_after),
        _ => None,
    })
}

impl<T: HttpTransport + 'static> SongCatalog for Songs<T> {
    fn charts(&self, range: ChartRange) -> CatalogAnswer<'_, Vec<OutSong>> {
        Box::pin(self.charts_of(range))
    }

    fn popular(&self, artist: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        let id = artist.to_ascii_lowercase();
        Box::pin(async move {
            if !is_uuid(&id) {
                return Ok(Vec::new());
            }
            self.popular_of(id, Urgency::Page).await
        })
    }

    fn popular_so_far(&self, artist: &str) -> CatalogAnswer<'_, SongsSoFar> {
        let id = artist.to_ascii_lowercase();
        Box::pin(async move {
            if !is_uuid(&id) {
                return Ok(SongsSoFar {
                    whole: true,
                    ..SongsSoFar::default()
                });
            }
            let early = || watch::Sender::new(None);
            let mut first = {
                let running = lock(&self.0.running);
                let mut all = lock(&self.0.early);
                all.retain(|a, t| {
                    t.receiver_count() > 0 || running.contains_key(&Self::popular_key(a))
                });
                all.entry(id.clone()).or_insert_with(early).subscribe()
            };
            let all = self.popular_of(id.clone(), Urgency::Page);
            tokio::select! {
                biased;
                r = all => Ok(SongsSoFar { songs: r?, whole: true }),
                Ok(songs) = first.wait_for(Option::is_some) => Ok(SongsSoFar {
                    songs: songs.clone().unwrap_or_default(),
                    whole: false,
                }),
            }
        })
    }

    fn find(&self, text: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        let text = text.to_owned();
        Box::pin(async move {
            let all = Arc::clone(&self.0).find_until(&text, |_| false);
            Ok(all.await?.songs)
        })
    }

    fn find_so_far(&self, text: &str) -> CatalogAnswer<'_, SongsSoFar> {
        let text = text.to_owned();
        Box::pin(Arc::clone(&self.0).find_until_any(text))
    }

    fn song(&self, recording: &str) -> CatalogAnswer<'_, Option<OutSong>> {
        let id = recording.to_ascii_lowercase();
        Box::pin(async move {
            if !is_uuid(&id) {
                return Ok(None);
            }
            let key = format!("song-{id}");
            self.kept(key, SONG_TTL, Urgency::Page, move |me, rank| async move {
                let mut s = me.song_now(&id, &rank).await?;
                // A list may have said more about it: other recordings of the song were on a single.
                let old = me.read::<Option<OutSong>>(&format!("song-{id}")).await;
                let said = Inner::<T>::fresh(&me.ways, &id).or(old.and_then(|k| k.data));
                if let (Some(s), Some(said)) = (&mut s, said) {
                    joined(s, &said);
                }
                let some = s.is_some();
                Ok((s, some))
            })
            .await
        })
    }

    fn similar(&self, artist: &str) -> CatalogAnswer<'_, Vec<MusicArtistHit>> {
        let id = artist.to_ascii_lowercase();
        Box::pin(async move {
            if !is_uuid(&id) {
                return Ok(Vec::new());
            }
            let key = format!("similar-{id}");
            self.kept(key, SIMILAR_TTL, Urgency::Search, move |me, _| async move {
                Ok((me.similar_now(&id).await?, true))
            })
            .await
        })
    }

    fn knows_similar(&self) -> bool {
        self.0.similar
    }

    fn person(&self, name: &str, mut by: KnownBy) -> CatalogAnswer<'_, Option<String>> {
        let name = name.to_owned();
        Box::pin(async move {
            if by.songs.is_empty() && by.albums.is_empty() {
                return Ok(None);
            }
            by.songs.sort();
            by.albums.sort();
            let titles = by.songs.iter().map(|s| &*s.0);
            let parts: Vec<&str> = std::iter::once(&*name)
                .chain(titles)
                .chain(by.albums.iter().map(|a| &**a))
                .collect();
            let key = format!("person-{}", mark(&parts));
            self.kept(
                key,
                PERSON_TTL,
                Urgency::Search,
                move |me, rank| async move {
                    let who = me.person_now(&name, &by, &rank).await?;
                    let some = who.is_some();
                    Ok((who, some))
                },
            )
            .await
        })
    }
}

mod search;
use search::Hit;
#[cfg(test)]
mod tests;
