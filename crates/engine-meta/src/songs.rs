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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use engine_domain::music_requests::{
    CatalogAnswer, ChartRange, KnownBy, MusicArtistHit, OutPerson, OutSong, SongCatalog,
    SongRelease, song_key,
};
use engine_domain::{EngineError, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::listenbrainz::LB_HOST;
use crate::musicbrainz::{MB_HOST, MbError, MusicBrainzClient, is_uuid, non_empty, norm, year_of};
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
const FILES_MAX: usize = 3000;

/// How many songs a chart has, and how many of them may be by one artist: the fans of one band
/// would fill it otherwise.
const CHART: usize = 50;
const PER_ARTIST: usize = 2;
const POPULAR: usize = 10;
const SIMILAR: usize = 30;
const FOUND: usize = 10;
/// What this week counts beside all the years.
const NOW_COUNTS: u64 = 20;
const FIND_TTL: Duration = Duration::from_secs(15 * 60);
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
}

type Lanes = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;
type Memory<V> = Mutex<HashMap<String, (Instant, V)>>;

struct Inner<T> {
    transport: T,
    mb: MusicBrainzClient<T>,
    limiter: Limiter,
    dir: PathBuf,
    lanes: Lanes,
    /// Until when a key, or all of ListenBrainz (`""`), is left alone.
    cool: Mutex<HashMap<String, Instant>>,
    found: Memory<Vec<OutSong>>,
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
    })
}

/// Songs with their counts, each song once. `heard` are lines of the public statistics about the
/// same people: they know songs the list may miss, and count what is one song together.
fn in_order(list: Vec<(OutSong, u64)>, heard: &[(Heard, u64)]) -> Vec<OutSong> {
    struct One {
        song: OutSong,
        best: u64,
        all: u64,
        stat: u64,
    }
    let mut by: HashMap<String, One> = HashMap::new();
    let mut order = Vec::new();
    for (song, n) in list {
        let k = song_key(&song.title);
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
        let k = song_key(&h.title);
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

/// The chart: one line per song, at most [`PER_ARTIST`] by the same artist.
pub fn chart_of(heard: &[Heard]) -> Vec<OutSong> {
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
    let mut sum: HashMap<(String, String), (u64, Option<&Heard>)> = HashMap::new();
    let mut order = Vec::new();
    for h in heard {
        let who = first(h)
            .or_else(|| known.get(&(norm(&h.artist), song_key(&h.title))).cloned())
            .unwrap_or_else(|| norm(&h.artist));
        let k = (who, song_key(&h.title));
        let e = sum.entry(k.clone()).or_insert_with(|| {
            order.push(k);
            (0, None)
        });
        e.0 += h.count;
        if h.mbid.is_some() && e.1.is_none() {
            e.1 = Some(h);
        }
    }
    let mut lines: Vec<_> = order
        .into_iter()
        .filter_map(|k| {
            let (n, h) = sum.remove(&k)?;
            Some((k.0, n, h?))
        })
        .collect();
    lines.sort_by_key(|l| std::cmp::Reverse(l.1));
    let mut per: HashMap<String, usize> = HashMap::new();
    lines
        .into_iter()
        .filter(|(who, _, _)| {
            let n = per.entry(who.clone()).or_default();
            *n += 1;
            *n <= PER_ARTIST
        })
        .take(CHART)
        .filter_map(|(_, _, h)| {
            Some(OutSong {
                mbid: h.mbid.clone()?,
                title: h.title.clone(),
                artists: people(h),
                duration_ms: None,
                on: None,
                also: Vec::new(),
            })
        })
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
            dir,
            lanes: Mutex::default(),
            cool: Mutex::default(),
            found: Mutex::default(),
            ways: Mutex::default(),
            similar: false,
        }))
    }
}

impl<T: HttpTransport + 'static> Inner<T> {
    fn cooling(&self, key: &str) -> bool {
        let now = Instant::now();
        let c = lock(&self.cool);
        c.get(key).is_some_and(|t| *t > now)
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
        let _ = tokio::task::spawn_blocking(move || store(&dir, &key, &bytes)).await;
    }

    /// A ListenBrainz answer; `None` when it has nothing yet (204).
    async fn ask(&self, req: HttpRequest) -> Got<Option<Value>> {
        // Gone or too busy: what it is asked does not matter then.
        if self.cooling("") {
            return Err(Miss(None));
        }
        self.limiter.wait().await;
        let host = req.url.host_str().unwrap_or_default().to_owned();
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
            // It wants an account for this one now: once a day is enough to look whether it still does.
            401 | 403 => return Err(Miss(Some(Duration::from_secs(DAY)))),
            _ => return Err(Miss(None)),
        }
        if resp.body.len() > MAX_BYTES {
            return Err(Miss(None));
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
                    x["total_listen_count"].as_u64()?,
                ))
            })
            .collect())
    }

    /// One page of a MusicBrainz search for recordings, and how many there are in all.
    async fn recordings(
        &self,
        query: &str,
        offset: usize,
        loose: bool,
    ) -> Got<(Vec<OutSong>, usize)> {
        let mut url = address(MB_HOST, "/ws/2/recording")?;
        url.query_pairs_mut()
            .append_pair("query", query)
            .append_pair("fmt", "json")
            .append_pair("limit", "100")
            .append_pair("offset", &offset.to_string());
        if loose {
            url.query_pairs_mut().append_pair("dismax", "true");
        }
        let v = self.mb.get_json_patient(url, MAX_BYTES).await?;
        let songs = v["recordings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(parse_song)
            .collect();
        let all = v["count"].as_u64().unwrap_or(0);
        Ok((songs, usize::try_from(all).unwrap_or(usize::MAX)))
    }

    async fn popular_now(self: Arc<Self>, artist: String) -> Got<(Vec<OutSong>, bool)> {
        let mut songs: Vec<OutSong> = Vec::new();
        let mut seen = HashSet::new();
        let mut whole = true;
        // The songs of the singles first: what is heard much is mostly one. A song that is also on a
        // sampler says so, therefore only live albums can be left out by asking.
        for kind in [
            "primarytype:single",
            "primarytype:album AND NOT secondarytype:live",
        ] {
            let q = format!("arid:{artist} AND status:official AND {kind}"); // lint-security: allow SEC-55 a search at MusicBrainz, no SQL
            for offset in [0, 100] {
                match self.recordings(&q, offset, false).await {
                    Ok((page, all)) => {
                        songs.extend(page.into_iter().filter(|s| seen.insert(s.mbid.clone())));
                        if all <= offset + 100 {
                            break;
                        }
                    }
                    Err(e) if songs.is_empty() => return Err(e),
                    Err(_) => {
                        whole = false;
                        break;
                    }
                }
            }
        }
        let ids: Vec<String> = songs.iter().map(|s| s.mbid.clone()).collect();
        let counts = self.counts(&ids).await?;
        // The songs most heard in the world know a famous artist better than two pages of recordings.
        let mut heard = Vec::new();
        for (range, weight) in [(ChartRange::AllTime, 1), (ChartRange::Week, NOW_COUNTS)] {
            let list = Songs(Arc::clone(&self)).stats(range).await;
            whole &= list.is_ok();
            heard.extend(
                list.unwrap_or_default()
                    .into_iter()
                    .filter(|h| h.artists.contains(&artist))
                    .map(|h| (h, weight)),
            );
        }
        let list = songs
            .into_iter()
            .map(|s| {
                let n = counts.get(&s.mbid).copied().unwrap_or(0);
                (s, n)
            })
            .collect();
        let mut out = in_order(list, &heard);
        out.truncate(POPULAR);
        self.look_up(&mut out).await;
        self.agree_all(&mut out).await;
        Ok((out, whole))
    }

    /// Fills in what the statistics do not know: who is on a song and what brings it. One call; what
    /// stays open is looked up when somebody opens the song. `false`: MusicBrainz did not answer.
    async fn look_up(&self, songs: &mut [OutSong]) -> bool {
        let open: Vec<&str> = songs
            .iter()
            .filter(|s| s.on.is_none())
            .map(|s| s.mbid.as_str())
            .collect();
        if open.is_empty() {
            return true;
        }
        let Ok((facts, _)) = self
            .recordings(&format!("rid:({})", open.join(" OR ")), 0, false)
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
                *s = f;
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
            .filter(|(at, _)| at.elapsed() < FIND_TTL)
            .map(|(_, v)| v.clone())
    }

    /// Everybody MusicBrainz knows by exactly this name, and whether that is all of them.
    async fn namesakes(&self, name: &str) -> Got<(Vec<String>, bool)> {
        let want = norm(name);
        let mut url = address(MB_HOST, "/ws/2/artist")?;
        url.query_pairs_mut()
            .append_pair(
                "query",
                &format!("artist:{}", crate::musicbrainz::phrase(name)),
            )
            .append_pair("fmt", "json")
            .append_pair("limit", "50");
        let v = self.mb.get_json_patient(url, MAX_BYTES).await?;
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
    async fn made_by(&self, artist: &str) -> Got<Made> {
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
            let v = self.mb.get_json_patient(url, MAX_BYTES).await?;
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
        let v = self.mb.get_json_patient(url, MAX_BYTES).await?;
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
    async fn person_now(&self, name: &str, by: &KnownBy) -> Got<Option<String>> {
        let (ids, all) = self.namesakes(name).await?;
        let mut fits: Vec<(usize, bool, String)> = Vec::new();
        for id in ids {
            let (n, sure) = self.made_by(&id).await?.fits(by);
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

    async fn song_now(&self, id: &str) -> Got<Option<OutSong>> {
        let mut url = address(MB_HOST, &format!("/ws/2/recording/{id}"))?;
        url.query_pairs_mut()
            .append_pair("inc", "artist-credits+releases+release-groups")
            .append_pair("fmt", "json");
        match self.mb.get_json(url, MAX_BYTES).await {
            Ok(v) => Ok(parse_song(&v)),
            Err(MbError::NotFound) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    async fn find_now(&self, text: &str) -> Got<Vec<OutSong>> {
        let (songs, _) = self.recordings(&plain_words(text), 0, true).await?;
        let ids: Vec<String> = songs.iter().map(|s| s.mbid.clone()).collect();
        // Without the counts the order of the search itself has to do.
        let counts = self.counts(&ids).await.unwrap_or_default();
        let mut by: HashMap<(String, String), usize> = HashMap::new();
        let mut out: Vec<(u64, OutSong)> = Vec::new();
        for s in songs {
            let n = counts.get(&s.mbid).copied().unwrap_or(0);
            let who = s.artists.first().map(|a| norm(&a.name)).unwrap_or_default();
            match by.get(&(who.clone(), song_key(&s.title))) {
                Some(&i) => {
                    let old = &mut out[i];
                    old.0 += n;
                    joined(&mut old.1, &s);
                }
                None => {
                    by.insert((who, song_key(&s.title)), out.len());
                    out.push((n, s));
                }
            }
        }
        // Stable: what nobody counted keeps its place behind the rest.
        out.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let mut out: Vec<OutSong> = out.into_iter().map(|(_, s)| s).take(FOUND).collect();
        for s in &mut out {
            self.agree(s).await;
        }
        Ok(out)
    }
}

/// What somebody made, by [`song_key`].
#[derive(Default)]
struct Made {
    songs: HashMap<String, Vec<Option<u64>>>,
    releases: HashSet<String>,
}

/// Names that half the world gave to a song or an album.
const COMMON: [&str; 14] = [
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

/// Words for a search that takes them as they are: signs of the query language would change it.
fn plain_words(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || "'’.-&".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .map(|w| w.trim_start_matches('-'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn address(host: &str, path: &str) -> Got<Url> {
    Url::parse(&format!("https://{host}{path}")).map_err(|_| Miss(None))
}

/// Writes one answer and keeps the folder small, the oldest first.
fn store(dir: &Path, key: &str, bytes: &[u8]) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{key}.tmp"));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{key}.json")));
    }
    let _ = std::fs::remove_file(&tmp);
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .filter_map(|e| {
            let e = e.ok()?;
            let at = e.metadata().ok()?.modified().ok()?;
            Some((at, e.path())).filter(|f| f.1.extension().is_some_and(|x| x == "json"))
        })
        .collect();
    if files.len() > FILES_MAX {
        files.sort();
        for (_, p) in &files[..files.len() - FILES_MAX * 9 / 10] {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl<T: HttpTransport + 'static> Songs<T> {
    /// The answer kept for `key`, or the one `make` brings. `make` also says whether it is whole.
    async fn kept<V, F, Fut>(&self, key: String, ttl: u64, make: F) -> Result<V>
    where
        V: Serialize + DeserializeOwned + Send + Sync + 'static,
        F: FnOnce(Arc<Inner<T>>) -> Fut + Send + 'static,
        Fut: Future<Output = Got<(V, bool)>> + Send,
    {
        let old = self.0.read::<V>(&key).await;
        let fresh = |k: &Kept<V>| k.until > now();
        if old.as_ref().is_some_and(fresh) || self.0.cooling(&key) {
            return old.map(|k| k.data).ok_or_else(external);
        }
        let me = Arc::clone(&self.0);
        // On its own: it is finished and kept also when nobody waits any more.
        let job = tokio::spawn(async move {
            let lane = me.lane(&key);
            let _one = lane.lock().await;
            if let Some(k) = me.read::<V>(&key).await
                && k.until > now()
            {
                return Ok(k.data);
            }
            if me.cooling(&key) {
                return Err(external());
            }
            match make(Arc::clone(&me)).await {
                Ok((v, whole)) => {
                    let good = if whole { ttl } else { ttl.min(HALF_TTL) };
                    me.write(&key, now() + good, &v).await;
                    Ok(v)
                }
                Err(Miss(after)) => {
                    me.leave_alone(&key, after.unwrap_or(COOL));
                    Err(external())
                }
            }
        });
        if let Some(k) = old {
            return Ok(k.data);
        }
        match tokio::time::timeout(PATIENCE, job).await {
            Ok(r) => r.unwrap_or_else(|_| Err(external())),
            Err(_) => Err(EngineError::Busy {
                retry_after: Duration::from_secs(5),
            }),
        }
    }

    async fn stats(&self, range: ChartRange) -> Result<Vec<Heard>> {
        let ttl = match range {
            ChartRange::Week | ChartRange::Month => CHART_TTL,
            _ => LONG_CHART_TTL,
        };
        self.kept(
            format!("heard-{}", range.as_str()),
            ttl,
            move |me| async move {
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
        self.kept(
            format!("chart-{}", range.as_str()),
            ttl,
            move |me| async move {
                let heard = Songs(Arc::clone(&me))
                    .stats(range)
                    .await
                    .map_err(|_| Miss(None))?;
                let mut list = chart_of(&heard);
                let whole = me.look_up(&mut list).await && !list.is_empty();
                me.agree_all(&mut list).await;
                Ok((list, whole))
            },
        )
        .await
    }
}

fn soon(m: Miss) -> EngineError {
    match m.0 {
        Some(retry_after) => EngineError::Busy { retry_after },
        None => external(),
    }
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
            self.kept(format!("popular-{id}"), POPULAR_TTL, move |me| {
                me.popular_now(id)
            })
            .await
        })
    }

    fn find(&self, text: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        let q = text.split_whitespace().collect::<Vec<_>>().join(" ");
        Box::pin(async move {
            if !(2..=100).contains(&q.chars().count()) || plain_words(&q).is_empty() {
                return Err(EngineError::invalid("q", "2 to 100 characters"));
            }
            let key = q.to_lowercase();
            if let Some(hit) = Inner::<T>::fresh(&self.0.found, &key) {
                return Ok(hit);
            }
            let found = self.0.find_now(&q).await.map_err(soon)?;
            keep(&self.0.found, key, found.clone());
            Ok(found)
        })
    }

    fn song(&self, recording: &str) -> CatalogAnswer<'_, Option<OutSong>> {
        let id = recording.to_ascii_lowercase();
        Box::pin(async move {
            if !is_uuid(&id) {
                return Ok(None);
            }
            self.kept(format!("song-{id}"), SONG_TTL, move |me| async move {
                let mut s = me.song_now(&id).await?;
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
            self.kept(format!("similar-{id}"), SIMILAR_TTL, move |me| async move {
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
            self.kept(key, PERSON_TTL, move |me| async move {
                let who = me.person_now(&name, &by).await?;
                let some = who.is_some();
                Ok((who, some))
            })
            .await
        })
    }
}

#[cfg(test)]
mod tests;
