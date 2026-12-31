//! MusicBrainz ids for artists and albums (no key needed). The ids come from the file tags first
//! (the scanner stores them); only an artist or album that has none is looked up by name, and only
//! when the caller says the window is open. MusicBrainz rules: at most one request a second, a
//! User-Agent that names the program and its version, a fixed host over https, answers cached
//! (a hit for good, a miss for 30 days) so the same name is never asked twice.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use std::collections::{HashMap, HashSet};

use engine_domain::music_requests::{
    AlbumFut, AlbumTrackLine, AlbumTracks, ArtistSoFar, CatalogAnswer, CatalogFut,
    MusicAlbumDetail, MusicAlbumHit, MusicAlbumInfo, MusicArtistDetail, MusicArtistHit,
    MusicCatalog, MusicNewRelease, MusicSearchResult, MusicTrackHit, NEW_RELEASE_BATCH,
    NewReleaseCatalog, ReleasesFut, TrackFacts,
};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, ItemRow, Provider, ProviderRef, Result};
use serde::{Deserialize, Serialize};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};
use tokio::sync::watch;

use crate::job::MetaEnv;
use crate::tmdb::Limiter;

/// The one host this module talks to.
pub const MB_HOST: &str = "musicbrainz.org";
/// Where the covers come from; only the engine's cover proxy talks to it, never the page.
pub const CAA_HOST: &str = "coverartarchive.org";
const USER_AGENT: &str = concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION"));
const MAX_BYTES: usize = 1024 * 1024;
/// Release groups per MusicBrainz page, and the most that are read of one artist.
const ARTIST_PAGE: usize = 100;
const ARTIST_ALBUMS_MAX: usize = 1500;
/// The longest "slow down" wait (seconds) that is waited out once instead of passed on.
const RETRY_WAIT_MAX: u64 = 2;
/// A page of 25 releases with every track.
const ALBUM_MAX_BYTES: usize = 6 * 1024 * 1024;
const MISS_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
/// A name matches only when MusicBrainz scores it at least this high.
const MIN_SCORE: i64 = 90;
/// Confidence of an id that came from a name lookup (a tag counts as sure).
const LOOKUP_CONFIDENCE: f64 = 0.8;
const PAUSE_KEY: &str = "mb.pause";
const PAUSE_FIRST_MS: i64 = 3_600_000;
const PAUSE_MAX_MS: i64 = 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MbError {
    #[error("MusicBrainz is not reachable")]
    Network,
    /// 429 or 503; the seconds of a `Retry-After` header, if there was one.
    #[error("MusicBrainz asks to slow down")]
    RateLimited(Option<u64>),
    #[error("MusicBrainz answered with an error")]
    Server,
    #[error("MusicBrainz does not know this id")]
    NotFound,
    #[error("MusicBrainz answered with something unreadable")]
    Parse,
    #[error("host not allowed")]
    HostNotAllowed,
}

impl MbError {
    /// A failure that says "try later" rather than "no such thing".
    pub(crate) fn transient(self) -> bool {
        matches!(
            self,
            MbError::Network | MbError::RateLimited(_) | MbError::Server
        )
    }
}

pub struct MusicBrainzClient<T> {
    transport: T,
    limiter: Arc<Limiter>,
    /// Searches somebody waits for right now; see [`Self::unhurried`].
    searches: watch::Sender<usize>,
    /// Of the unhurried calls only one stands in the limiter's line at a time.
    line: tokio::sync::Mutex<()>,
}

/// A search is under way until this is dropped.
struct Ahead<'a>(&'a watch::Sender<usize>);

impl Drop for Ahead<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

/// One limiter for every production client (the id job and the request search): MusicBrainz
/// allows one request a second per program, however many parts of it ask.
pub(crate) fn shared_limiter() -> Arc<Limiter> {
    static L: OnceLock<Arc<Limiter>> = OnceLock::new();
    Arc::clone(L.get_or_init(|| Arc::new(Limiter::new(1))))
}

/// Letters and digits only, lower case: "AC/DC" and "ac dc" meet.
pub(crate) fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A value inside a Lucene phrase.
pub(crate) fn phrase(s: &str) -> String {
    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
    format!("\"{}\"", clean.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

impl<T: HttpTransport> MusicBrainzClient<T> {
    pub fn new(transport: T) -> Self {
        MusicBrainzClient {
            transport,
            limiter: shared_limiter(),
            searches: watch::Sender::new(0),
            line: tokio::sync::Mutex::default(),
        }
    }

    /// `per_second` above 1 is for tests only.
    #[doc(hidden)]
    pub fn with_rate(transport: T, per_second: u32) -> Self {
        MusicBrainzClient {
            transport,
            limiter: Arc::new(Limiter::new(per_second)),
            searches: watch::Sender::new(0),
            line: tokio::sync::Mutex::default(),
        }
    }

    /// Held by a search over all its calls: unhurried ones stay back meanwhile.
    fn ahead(&self) -> Ahead<'_> {
        self.searches.send_modify(|n| *n += 1);
        Ahead(&self.searches)
    }

    /// The turn of a call that is part of a longer reading: after every search, and one at a time,
    /// so a search that comes finds at most one of them before it.
    async fn unhurried(&self) {
        let _one = self.line.lock().await;
        let _ = self.searches.subscribe().wait_for(|n| *n == 0).await;
        self.limiter.wait().await;
    }

    async fn search(
        &self,
        entity: &str,
        query: &str,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.search_n(entity, query, 5).await
    }

    async fn search_n(
        &self,
        entity: &str,
        query: &str,
        limit: u32,
    ) -> std::result::Result<serde_json::Value, MbError> {
        let mut url =
            Url::parse(&format!("https://{MB_HOST}/ws/2/{entity}")).map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("query", query)
            .append_pair("fmt", "json")
            .append_pair("limit", &limit.to_string());
        self.get_json(url, MAX_BYTES).await
    }

    /// For the albums of an artist, up to six calls in a row: searches go first. A short "slow down" (503/429 with a wait of at most
    /// `RETRY_WAIT_MAX`) is tried once more after the wait, since MusicBrainz sends it whenever
    /// the IP's whole traffic is a bit above one per second (another engine or tool on the same
    /// network). Background jobs keep [`Self::get_json`] and pause instead.
    pub(crate) async fn get_json_patient(
        &self,
        url: Url,
        max_bytes: usize,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.unhurried().await;
        match self.fetch(url.clone(), max_bytes).await {
            Err(MbError::RateLimited(after)) if after.unwrap_or(1) <= RETRY_WAIT_MAX => {
                tokio::time::sleep(Duration::from_secs(after.unwrap_or(1).max(1))).await;
                self.unhurried().await;
                self.fetch(url, max_bytes).await
            }
            r => r,
        }
    }

    pub(crate) async fn get_json(
        &self,
        url: Url,
        max_bytes: usize,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.limiter.wait().await;
        self.fetch(url, max_bytes).await
    }

    /// The call itself; whoever makes it has waited for its turn.
    async fn fetch(
        &self,
        url: Url,
        max_bytes: usize,
    ) -> std::result::Result<serde_json::Value, MbError> {
        let mut req = HttpRequest::new(Method::Get, url);
        req.set_header("User-Agent", USER_AGENT);
        req.set_header("Accept", "application/json");
        req.timeout = Some(Duration::from_secs(20));
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(|_| MbError::Network)?;
        if resp
            .url
            .as_ref()
            .is_some_and(|u| u.host_str() != Some(MB_HOST) || u.scheme() != "https")
        {
            return Err(MbError::HostNotAllowed);
        }
        match resp.status {
            200..=299 => {}
            404 => return Err(MbError::NotFound),
            429 | 503 => {
                let after = resp
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                return Err(MbError::RateLimited(after));
            }
            _ => return Err(MbError::Server),
        }
        if resp.body.len() > max_bytes {
            return Err(MbError::Parse);
        }
        serde_json::from_slice(&resp.body).map_err(|_| MbError::Parse)
    }

    /// The usual edition of a release group: the track count most official releases agree on
    /// and the summed length of the first of them that has every length (Soularr's rule). `None`
    /// when MusicBrainz has no release for the group.
    pub async fn album_tracks(
        &self,
        release_group: &str,
    ) -> std::result::Result<Option<AlbumTracks>, MbError> {
        if !is_uuid(release_group) {
            return Ok(None);
        }
        let mut url =
            Url::parse(&format!("https://{MB_HOST}/ws/2/release")).map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("release-group", release_group)
            .append_pair("inc", "recordings+artist-credits")
            .append_pair("fmt", "json")
            .append_pair("limit", "25");
        let v = self.get_json(url, ALBUM_MAX_BYTES).await?;
        Ok(pick_edition(&v))
    }

    /// The MusicBrainz id of the artist with exactly this name. When several different artists
    /// carry the name with a sure score it is ambiguous and there is no answer.
    pub async fn find_artist(&self, name: &str) -> std::result::Result<Option<String>, MbError> {
        let v = self
            .search("artist", &format!("artist:{}", phrase(name)))
            .await?;
        let want = norm(name);
        let mut ids: Vec<String> = Vec::new();
        for x in v["artists"].as_array().into_iter().flatten() {
            let Some(id) = x["id"].as_str().filter(|i| is_uuid(i)) else {
                continue;
            };
            let sure = x["score"].as_i64().unwrap_or(0) >= MIN_SCORE
                && !want.is_empty()
                && x["name"].as_str().is_some_and(|n| norm(n) == want);
            if sure && !ids.iter().any(|i| i == id) {
                ids.push(id.to_owned());
            }
        }
        Ok(if ids.len() == 1 { ids.pop() } else { None })
    }

    /// The release id and release group id of the album of this artist. Releases of one release
    /// group are the same album (editions); two groups with the name are ambiguous, unless the
    /// album already carries a release group id from a tag (`hint_group`), which decides.
    pub async fn find_album(
        &self,
        artist: &str,
        album: &str,
        hint_group: Option<&str>,
    ) -> std::result::Result<Option<(String, Option<String>)>, MbError> {
        let lucene = format!("release:{} artist:{}", phrase(album), phrase(artist));
        let v = self.search("release", &lucene).await?;
        let want = norm(album);
        let mut found: Vec<(String, Option<String>)> = Vec::new();
        for x in v["releases"].as_array().into_iter().flatten() {
            let Some(id) = x["id"].as_str().filter(|i| is_uuid(i)) else {
                continue;
            };
            let sure = x["score"].as_i64().unwrap_or(0) >= MIN_SCORE
                && !want.is_empty()
                && x["title"].as_str().is_some_and(|n| norm(n) == want);
            if sure {
                let rg = x["release-group"]["id"]
                    .as_str()
                    .filter(|i| is_uuid(i))
                    .map(str::to_owned);
                found.push((id.to_owned(), rg));
            }
        }
        if let Some(h) = hint_group
            && let Some(hit) = found.iter().find(|(_, rg)| rg.as_deref() == Some(h))
        {
            return Ok(Some(hit.clone()));
        }
        // The same album is one release group (or, without one, the release itself).
        let mut groups: Vec<&str> = found
            .iter()
            .map(|(id, rg)| rg.as_deref().unwrap_or(id.as_str()))
            .collect();
        groups.sort_unstable();
        groups.dedup();
        Ok(if groups.len() == 1 {
            found.into_iter().next()
        } else {
            None
        })
    }
}

/// Backslash before every character Lucene reads as syntax, so typed text is only text.
fn lucene_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars().filter(|c| !c.is_control()) {
        if "+-&|!(){}[]^\"~*?:\\/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub(crate) fn year_of(date: Option<&str>) -> Option<i32> {
    date?.get(..4)?.parse().ok()
}

pub(crate) fn non_empty(v: &serde_json::Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The credited artist (name, id) of the first credit of a MusicBrainz entity.
fn first_credit(v: &serde_json::Value) -> (Option<String>, Option<String>) {
    let credit = v["artist-credit"].as_array().and_then(|c| c.first());
    let name =
        credit.and_then(|c| non_empty(&c["name"]).or_else(|| non_empty(&c["artist"]["name"])));
    let id = credit
        .and_then(|c| c["artist"]["id"].as_str())
        .filter(|i| is_uuid(i))
        .map(str::to_ascii_lowercase);
    (name, id)
}

/// The release a recording is first found on: (release group id, release title).
fn first_release(v: &serde_json::Value) -> (Option<String>, Option<String>) {
    let rel = v["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .min_by_key(|r| {
            (
                r["status"].as_str() != Some("Official"),
                r["date"].as_str().unwrap_or("9999").to_owned(),
            )
        });
    let group = rel
        .and_then(|r| r["release-group"]["id"].as_str())
        .filter(|i| is_uuid(i))
        .map(str::to_ascii_lowercase);
    (group, rel.and_then(|r| non_empty(&r["title"])))
}

/// One hit of a recording search; a hit without a valid id or a title is dropped.
fn track_hit(x: &serde_json::Value) -> Option<MusicTrackHit> {
    let mbid = x["id"]
        .as_str()
        .filter(|i| is_uuid(i))?
        .to_ascii_lowercase();
    let (artist, artist_mbid) = first_credit(x);
    let (album_mbid, album_title) = first_release(x);
    Some(MusicTrackHit {
        mbid,
        title: non_empty(&x["title"])?,
        artist,
        artist_mbid,
        cover_url: album_mbid
            .as_ref()
            .map(|g| format!("/swiftly/v1/music/cover/release-group/{g}")),
        album_mbid,
        album_title,
        duration_ms: x["length"].as_u64().filter(|l| *l > 0),
    })
}

/// The track lines of the usual edition inside a browse answer of `/ws/2/release` (same pick as
/// [`pick_edition`]: the track count most official releases agree on, the smaller on a tie).
pub fn edition_lines(v: &serde_json::Value) -> Vec<AlbumTrackLine> {
    let all: Vec<&serde_json::Value> = v["releases"].as_array().into_iter().flatten().collect();
    let official: Vec<&serde_json::Value> = all
        .iter()
        .copied()
        .filter(|r| r["status"].as_str() == Some("Official"))
        .collect();
    let pool = if official.is_empty() { all } else { official };
    let lines = |r: &serde_json::Value| -> Vec<AlbumTrackLine> {
        let mut out = Vec::new();
        for (di, m) in r["media"].as_array().into_iter().flatten().enumerate() {
            if m["format"]
                .as_str()
                .is_some_and(|f| f.contains("DVD-Video"))
            {
                continue;
            }
            for (ti, t) in m["tracks"].as_array().into_iter().flatten().enumerate() {
                let Some(title) = non_empty(&t["title"]) else {
                    continue;
                };
                out.push(AlbumTrackLine {
                    mbid: t["recording"]["id"]
                        .as_str()
                        .filter(|i| is_uuid(i))
                        .map(str::to_ascii_lowercase),
                    disc: u32::try_from(di + 1).unwrap_or(1),
                    number: u32::try_from(ti + 1).unwrap_or(1),
                    title,
                    duration_ms: t["length"]
                        .as_u64()
                        .or_else(|| t["recording"]["length"].as_u64())
                        .filter(|l| *l > 0),
                });
            }
        }
        out
    };
    let cands: Vec<Vec<AlbumTrackLine>> = pool
        .iter()
        .map(|r| lines(r))
        .filter(|l| !l.is_empty())
        .collect();
    let mut best: Option<(usize, usize)> = None;
    for c in &cands {
        let n = cands.iter().filter(|o| o.len() == c.len()).count();
        if best.is_none_or(|(len, k)| n > k || (n == k && c.len() < len)) {
            best = Some((c.len(), n));
        }
    }
    let Some((len, _)) = best else {
        return Vec::new();
    };
    let same = || cands.iter().filter(|c| c.len() == len);
    same()
        .find(|c| c.iter().all(|l| l.duration_ms.is_some()))
        .or_else(|| same().next())
        .cloned()
        .unwrap_or_default()
}

impl<T: HttpTransport> MusicBrainzClient<T> {
    /// Recordings by free text, best score first.
    pub async fn search_recordings(
        &self,
        text: &str,
        limit: u32,
    ) -> std::result::Result<Vec<MusicTrackHit>, MbError> {
        let v = self
            .search_n("recording", &lucene_escape(text), limit.clamp(1, 25))
            .await?;
        Ok(v["recordings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(track_hit)
            .collect())
    }

    /// One recording with its artist and first release. `None`: MusicBrainz does not know it.
    pub async fn lookup_recording(
        &self,
        id: &str,
    ) -> std::result::Result<Option<TrackFacts>, MbError> {
        if !is_uuid(id) {
            return Ok(None);
        }
        let mut url = Url::parse(&format!(
            "https://{MB_HOST}/ws/2/recording/{}",
            id.to_ascii_lowercase()
        ))
        .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("inc", "artist-credits+releases")
            .append_pair("fmt", "json");
        let v = match self.get_json(url, MAX_BYTES).await {
            Ok(v) => v,
            Err(MbError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let (artist, _) = first_credit(&v);
        let (_, album) = first_release(&v);
        Ok(Some(TrackFacts {
            title: non_empty(&v["title"]).ok_or(MbError::Parse)?,
            artist,
            album,
            year: year_of(v["first-release-date"].as_str()),
            length_ms: v["length"].as_u64().unwrap_or(0),
        }))
    }

    /// An album with the track lines of its usual edition. `None`: unknown group.
    pub async fn album_detail(
        &self,
        release_group: &str,
    ) -> std::result::Result<Option<MusicAlbumDetail>, MbError> {
        let Some(a) = self.lookup_release_group(release_group).await? else {
            return Ok(None);
        };
        let mut url =
            Url::parse(&format!("https://{MB_HOST}/ws/2/release")).map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("release-group", &a.mbid)
            .append_pair("inc", "recordings+artist-credits")
            .append_pair("fmt", "json")
            .append_pair("limit", "25");
        let v = self.get_json(url, ALBUM_MAX_BYTES).await?;
        Ok(Some(MusicAlbumDetail {
            album: MusicAlbumHit {
                cover_url: format!("/swiftly/v1/music/cover/release-group/{}", a.mbid),
                secondary_types: Vec::new(),
                mbid: a.mbid,
                title: a.title,
                artist: a.artist,
                artist_mbid: a.artist_mbid,
                primary_type: a.primary_type,
                year: a.year,
                release_date: None,
            },
            tracks: edition_lines(&v),
        }))
    }

    /// An artist with their albums, EPs and singles, newest first, page by page; `so_far` hears of
    /// every page but the last. The list names the artist too: their own address is asked only when
    /// it does not, so an artist whose address fails still has a page.
    async fn read_artist(
        &self,
        id: &str,
        so_far: impl Fn(MusicArtistDetail),
    ) -> std::result::Result<Option<(MusicArtistDetail, Extent)>, MbError> {
        if !is_uuid(id) {
            return Ok(None);
        }
        let id = id.to_ascii_lowercase();
        let mut artist: Option<MusicArtistHit> = None;
        let mut albums: Vec<MusicAlbumHit> = Vec::new();
        // An album added while the pages are read moves the rest on: the last one of a page
        // comes again as the first of the next.
        let mut seen = HashSet::new();
        let mut offset = 0usize;
        let extent = loop {
            let mut url = Url::parse(&format!("https://{MB_HOST}/ws/2/release-group"))
                .map_err(|_| MbError::Parse)?;
            url.query_pairs_mut()
                .append_pair("artist", &id)
                .append_pair("type", "album|ep|single")
                .append_pair("inc", "artist-credits")
                .append_pair("fmt", "json")
                .append_pair("limit", &ARTIST_PAGE.to_string())
                .append_pair("offset", &offset.to_string());
            let v = match self.get_json_patient(url, MAX_BYTES).await {
                Ok(v) => v,
                // A later page that fails keeps what the first pages brought.
                Err(e) if offset > 0 => {
                    tracing::info!(error = %e, albums = albums.len(), "only some albums of an artist could be read");
                    break Extent::Some;
                }
                Err(MbError::NotFound) => return Ok(None),
                Err(e) => return Err(e),
            };
            let groups = v["release-groups"].as_array();
            if artist.is_none() {
                artist = groups.into_iter().flatten().find_map(|g| credited(g, &id));
            }
            albums.extend(
                groups
                    .into_iter()
                    .flatten()
                    .filter_map(album_hit)
                    .filter(|a| seen.insert(a.mbid.clone())),
            );
            let page = groups.map_or(0, Vec::len);
            offset += page;
            let count = v["release-group-count"]
                .as_u64()
                .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
            if page == 0 || offset >= count {
                break Extent::All;
            }
            if offset >= ARTIST_ALBUMS_MAX {
                break Extent::Most;
            }
            if let Some(artist) = &artist {
                so_far(discography(artist.clone(), albums.clone()));
            }
        };
        let artist = match artist {
            Some(a) => a,
            None => match self.artist_facts(&id).await? {
                Some(a) => a,
                None => return Ok(None),
            },
        };
        Ok(Some((discography(artist, albums), extent)))
    }

    async fn artist_facts(&self, id: &str) -> std::result::Result<Option<MusicArtistHit>, MbError> {
        let mut url = Url::parse(&format!("https://{MB_HOST}/ws/2/artist/{id}"))
            .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut().append_pair("fmt", "json");
        match self.get_json_patient(url, MAX_BYTES).await {
            Ok(v) => artist_of(&v, id).map(Some).ok_or(MbError::Parse),
            Err(MbError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// How much of a discography a reading brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Extent {
    All,
    /// As much as is ever read: there is no more to wait for.
    Most,
    /// It broke off.
    Some,
}

fn artist_of(v: &serde_json::Value, id: &str) -> Option<MusicArtistHit> {
    Some(MusicArtistHit {
        mbid: id.to_owned(),
        name: non_empty(&v["name"])?,
        disambiguation: non_empty(&v["disambiguation"]),
        country: non_empty(&v["country"]),
    })
}

/// The artist `id` as a release group credits them, by their own name and not the one on the cover.
fn credited(group: &serde_json::Value, id: &str) -> Option<MusicArtistHit> {
    let mut credits = group["artist-credit"].as_array()?.iter();
    let ours = credits.find(|c| {
        c["artist"]["id"]
            .as_str()
            .is_some_and(|i| i.eq_ignore_ascii_case(id))
    })?;
    artist_of(&ours["artist"], id)
}

fn discography(artist: MusicArtistHit, mut albums: Vec<MusicAlbumHit>) -> MusicArtistDetail {
    albums.sort_by(|a, b| b.year.cmp(&a.year).then_with(|| a.title.cmp(&b.title)));
    MusicArtistDetail { artist, albums }
}

/// One release group as a lookup returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbAlbum {
    pub mbid: String,
    pub title: String,
    /// `Album`, `EP`, `Single`, ...
    pub primary_type: Option<String>,
    pub year: Option<i32>,
    pub artist: Option<String>,
    pub artist_mbid: Option<String>,
    /// The earliest official release of the group.
    pub release: Option<String>,
}

/// One artist as a lookup returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbArtist {
    pub mbid: String,
    pub name: String,
}

/// The hits of a release-group search, each album once.
fn album_hits(v: &serde_json::Value) -> Vec<MusicAlbumHit> {
    let mut seen = HashSet::new();
    v["release-groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(album_hit)
        .filter(|a| seen.insert(a.mbid.clone()))
        .collect()
}

/// One hit of a release-group search; a hit without a valid id is dropped.
fn album_hit(x: &serde_json::Value) -> Option<MusicAlbumHit> {
    let mbid = x["id"]
        .as_str()
        .filter(|i| is_uuid(i))?
        .to_ascii_lowercase();
    let credit = x["artist-credit"].as_array().and_then(|c| c.first());
    let artist_mbid = credit
        .and_then(|c| c["artist"]["id"].as_str())
        .filter(|i| is_uuid(i))
        .map(str::to_ascii_lowercase);
    let artist =
        credit.and_then(|c| non_empty(&c["name"]).or_else(|| non_empty(&c["artist"]["name"])));
    Some(MusicAlbumHit {
        cover_url: format!("/swiftly/v1/music/cover/release-group/{mbid}"),
        mbid,
        title: non_empty(&x["title"])?,
        artist,
        artist_mbid,
        primary_type: non_empty(&x["primary-type"]),
        secondary_types: x["secondary-types"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect(),
        year: year_of(x["first-release-date"].as_str()),
        release_date: x["first-release-date"]
            .as_str()
            .and_then(engine_domain::requests::iso_date),
    })
}

impl<T: HttpTransport> MusicBrainzClient<T> {
    /// Artists by free text, best score first. A hit without a valid id is dropped.
    pub async fn search_artists(
        &self,
        text: &str,
        limit: u32,
    ) -> std::result::Result<Vec<MusicArtistHit>, MbError> {
        let v = self
            .search_n("artist", &lucene_escape(text), limit.clamp(1, 25))
            .await?;
        Ok(v["artists"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| {
                let mbid = x["id"]
                    .as_str()
                    .filter(|i| is_uuid(i))?
                    .to_ascii_lowercase();
                Some(MusicArtistHit {
                    mbid,
                    name: non_empty(&x["name"])?,
                    disambiguation: non_empty(&x["disambiguation"]),
                    country: non_empty(&x["country"]),
                })
            })
            .collect())
    }

    /// Albums (release groups) by free text, best score first, each with its Cover Art Archive
    /// front cover address (built from the id; nothing is fetched here).
    pub async fn search_albums(
        &self,
        text: &str,
        limit: u32,
    ) -> std::result::Result<Vec<MusicAlbumHit>, MbError> {
        let v = self
            .search_n("release-group", &lucene_escape(text), limit.clamp(1, 25))
            .await?;
        Ok(album_hits(&v))
    }

    /// Albums for an identify search: the title as a phrase, narrowed by the artist name when
    /// there is one (a title alone is the fallback of the caller).
    pub async fn search_albums_by(
        &self,
        title: &str,
        artist: Option<&str>,
        limit: u32,
    ) -> std::result::Result<Vec<MusicAlbumHit>, MbError> {
        let mut q = format!("releasegroup:{}", phrase(title)); // lint-security: allow SEC-55 (MusicBrainz search text over HTTP, not SQL)
        if let Some(a) = artist.map(str::trim).filter(|a| !a.is_empty()) {
            q.push_str(&format!(" AND artist:{}", phrase(a)));
        }
        let v = self
            .search_n("release-group", &q, limit.clamp(1, 25))
            .await?;
        Ok(album_hits(&v))
    }

    /// One release group with its artist credit and its usual release (the earliest official one).
    pub async fn lookup_release_group(
        &self,
        id: &str,
    ) -> std::result::Result<Option<MbAlbum>, MbError> {
        if !is_uuid(id) {
            return Ok(None);
        }
        let mut url = Url::parse(&format!(
            "https://{MB_HOST}/ws/2/release-group/{}",
            id.to_ascii_lowercase()
        ))
        .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("inc", "artist-credits+releases")
            .append_pair("fmt", "json");
        let v = match self.get_json(url, MAX_BYTES).await {
            Ok(v) => v,
            Err(MbError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(mbid) = v["id"].as_str().filter(|i| is_uuid(i)) else {
            return Err(MbError::Parse);
        };
        let release = v["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["id"].as_str().is_some_and(is_uuid))
            .min_by_key(|r| {
                (
                    r["status"].as_str() != Some("Official"),
                    r["date"].as_str().unwrap_or("9999").to_owned(),
                )
            })
            .and_then(|r| r["id"].as_str())
            .map(str::to_ascii_lowercase);
        let credit = v["artist-credit"].as_array().and_then(|c| c.first());
        Ok(Some(MbAlbum {
            mbid: mbid.to_ascii_lowercase(),
            title: non_empty(&v["title"]).ok_or(MbError::Parse)?,
            primary_type: non_empty(&v["primary-type"]),
            year: year_of(v["first-release-date"].as_str()),
            artist: credit
                .and_then(|c| non_empty(&c["name"]).or_else(|| non_empty(&c["artist"]["name"]))),
            artist_mbid: credit
                .and_then(|c| c["artist"]["id"].as_str())
                .filter(|i| is_uuid(i))
                .map(str::to_ascii_lowercase),
            release,
        }))
    }

    /// The release group a release belongs to, looked up as that group.
    pub async fn release_group_of(
        &self,
        release: &str,
    ) -> std::result::Result<Option<String>, MbError> {
        if !is_uuid(release) {
            return Ok(None);
        }
        let mut url = Url::parse(&format!(
            "https://{MB_HOST}/ws/2/release/{}",
            release.to_ascii_lowercase()
        ))
        .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("inc", "release-groups")
            .append_pair("fmt", "json");
        match self.get_json(url, MAX_BYTES).await {
            Ok(v) => Ok(v["release-group"]["id"]
                .as_str()
                .filter(|i| is_uuid(i))
                .map(str::to_ascii_lowercase)),
            Err(MbError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The outside links MusicBrainz keeps for one artist (`inc=url-rels`), as the raw answer.
    pub async fn artist_url_rels(
        &self,
        id: &str,
    ) -> std::result::Result<serde_json::Value, MbError> {
        if !is_uuid(id) {
            return Err(MbError::NotFound);
        }
        let mut url = Url::parse(&format!(
            "https://{MB_HOST}/ws/2/artist/{}",
            id.to_ascii_lowercase()
        ))
        .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("inc", "url-rels")
            .append_pair("fmt", "json");
        self.get_json(url, MAX_BYTES).await
    }

    /// One artist by id.
    pub async fn lookup_artist(&self, id: &str) -> std::result::Result<Option<MbArtist>, MbError> {
        if !is_uuid(id) {
            return Ok(None);
        }
        let mut url = Url::parse(&format!(
            "https://{MB_HOST}/ws/2/artist/{}",
            id.to_ascii_lowercase()
        ))
        .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut().append_pair("fmt", "json");
        let v = match self.get_json(url, MAX_BYTES).await {
            Ok(v) => v,
            Err(MbError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(mbid) = v["id"].as_str().filter(|i| is_uuid(i)) else {
            return Err(MbError::Parse);
        };
        Ok(Some(MbArtist {
            mbid: mbid.to_ascii_lowercase(),
            name: non_empty(&v["name"]).ok_or(MbError::Parse)?,
        }))
    }
}

/// How long a search answer is reused, and how many answers are kept.
const SEARCH_TTL: Duration = Duration::from_secs(15 * 60);
const SEARCH_CACHE_MAX: usize = 256;
const SEARCH_LIMIT: u32 = 8;

/// The request search: artists and albums for one text, cached so the same text is never asked
/// twice inside [`SEARCH_TTL`], and paced by the client's one-request-a-second limiter.
pub struct MusicSearch<T> {
    client: Arc<MusicBrainzClient<T>>,
    cache: Mutex<HashMap<String, (Instant, MusicSearchResult)>>,
    tracks: TtlCache<Vec<MusicTrackHit>>,
    albums: TtlCache<MusicAlbumDetail>,
    artists: Arc<Shelf>,
    /// The artists being read right now; whoever wants one of them waits for that reading.
    reading: Arc<Mutex<HashMap<String, watch::Receiver<Reading>>>>,
}

/// A reading of an artist: the albums of the pages so far, and in the end what became of it.
#[derive(Debug, Clone, Default)]
struct Reading {
    so_far: Option<MusicArtistDetail>,
    end: Option<std::result::Result<Option<(MusicArtistDetail, Extent)>, MbError>>,
}

/// A discography that was read to the end is good for this long; the old one stands while the new one is read.
const ARTIST_TTL: u64 = 24 * 3600;
/// So long an artist is left alone whose reading failed, if MusicBrainz names no time.
const ARTIST_COOL: Duration = Duration::from_secs(20);

#[derive(Clone, Serialize, Deserialize)]
struct KeptArtist {
    /// Unix seconds.
    at: u64,
    extent: Extent,
    detail: MusicArtistDetail,
}

impl KeptArtist {
    fn whole(&self) -> bool {
        self.extent == Extent::All
    }
    fn fresh(&self) -> bool {
        self.extent != Extent::Some
            && unix_now()
                .checked_sub(self.at)
                .is_some_and(|a| a < ARTIST_TTL)
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The discographies that were read, in memory and, with a folder, also over a restart.
#[derive(Default)]
struct Shelf {
    dir: Option<std::path::PathBuf>,
    kept: Mutex<HashMap<String, KeptArtist>>,
    cool: Mutex<HashMap<String, Instant>>,
}

impl Shelf {
    async fn get(&self, id: &str) -> Option<KeptArtist> {
        if let Some(k) = self.held().get(id) {
            return Some(k.clone());
        }
        let path = self.dir.as_ref()?.join(format!("{id}.json"));
        let k: KeptArtist = tokio::task::spawn_blocking(move || {
            serde_json::from_slice(&std::fs::read(path).ok()?).ok()
        })
        .await
        .ok()??;
        self.hold(id, &k);
        Some(k)
    }

    fn held(&self) -> std::sync::MutexGuard<'_, HashMap<String, KeptArtist>> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn hold(&self, id: &str, k: &KeptArtist) {
        let mut m = self.held();
        if m.len() >= SEARCH_CACHE_MAX {
            m.clear();
        }
        m.insert(id.to_owned(), k.clone());
    }

    /// Keeps what a reading brought. One that broke off takes nothing away that was known.
    async fn put(&self, id: &str, mut detail: MusicArtistDetail, extent: Extent) {
        if extent == Extent::Some
            && let Some(old) = self.get(id).await
        {
            if old.extent != Extent::Some {
                return;
            }
            let new: HashSet<String> = detail.albums.iter().map(|a| a.mbid.clone()).collect();
            let rest = old.detail.albums.into_iter();
            detail
                .albums
                .extend(rest.filter(|a| !new.contains(&a.mbid)));
            detail = discography(detail.artist, detail.albums);
        }
        let k = KeptArtist {
            at: unix_now(),
            extent,
            detail,
        };
        self.hold(id, &k);
        if let (Some(dir), Ok(bytes)) = (self.dir.clone(), serde_json::to_vec(&k)) {
            let id = id.to_owned();
            let _ =
                tokio::task::spawn_blocking(move || crate::songs::store(&dir, &id, &bytes)).await;
        }
    }

    /// How long this artist is still left alone.
    fn cooling(&self, id: &str) -> Option<Duration> {
        let c = self.cool.lock().unwrap_or_else(|e| e.into_inner());
        c.get(id)?.checked_duration_since(Instant::now())
    }

    fn leave_alone(&self, id: &str, how_long: Duration) {
        let now = Instant::now();
        let mut c = self.cool.lock().unwrap_or_else(|e| e.into_inner());
        c.retain(|_, t| *t > now);
        c.insert(id.to_owned(), now + how_long);
    }
}

/// A small answer cache with the search's lifetime and size cap.
struct TtlCache<V>(Mutex<HashMap<String, (Instant, V)>>);

impl<V: Clone> TtlCache<V> {
    fn new() -> Self {
        TtlCache(Mutex::new(HashMap::new()))
    }
    fn get(&self, key: &str) -> Option<V> {
        let c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        c.get(key)
            .filter(|(at, _)| at.elapsed() < SEARCH_TTL)
            .map(|(_, v)| v.clone())
    }
    fn put(&self, key: String, v: &V) {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() >= SEARCH_CACHE_MAX {
            c.retain(|_, (at, _)| at.elapsed() < SEARCH_TTL);
            if c.len() >= SEARCH_CACHE_MAX {
                c.clear();
            }
        }
        c.insert(key, (Instant::now(), v.clone()));
    }
}

fn mb_err(e: MbError) -> EngineError {
    match e {
        MbError::RateLimited(after) => EngineError::Busy {
            retry_after: Duration::from_secs(after.unwrap_or(5).clamp(1, 120)),
        },
        _ => EngineError::External {
            provider: "musicbrainz".into(),
        },
    }
}

impl<T: HttpTransport> MusicSearch<T> {
    pub fn new(client: MusicBrainzClient<T>) -> Self {
        MusicSearch {
            client: Arc::new(client),
            cache: Mutex::new(HashMap::new()),
            tracks: TtlCache::new(),
            albums: TtlCache::new(),
            artists: Arc::default(),
            reading: Arc::default(),
        }
    }

    /// Keeps the discographies in `dir`, so a page is there at once also after a restart.
    #[must_use]
    pub fn with_shelf(mut self, dir: std::path::PathBuf) -> Self {
        self.artists = Arc::new(Shelf {
            dir: Some(dir),
            ..Shelf::default()
        });
        self
    }

    fn cached(&self, key: &str) -> Option<MusicSearchResult> {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.get(key)
            .filter(|(at, _)| at.elapsed() < SEARCH_TTL)
            .map(|(_, r)| r.clone())
    }

    fn remember(&self, key: String, r: &MusicSearchResult) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() >= SEARCH_CACHE_MAX {
            c.retain(|_, (at, _)| at.elapsed() < SEARCH_TTL);
            if c.len() >= SEARCH_CACHE_MAX {
                c.clear();
            }
        }
        c.insert(key, (Instant::now(), r.clone()));
    }

    pub async fn search_text(&self, text: &str) -> Result<MusicSearchResult> {
        let q = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if q.chars().count() < 2 || q.chars().count() > 100 {
            return Err(EngineError::invalid("q", "2 to 100 characters"));
        }
        let key = q.to_lowercase();
        if let Some(hit) = self.cached(&key) {
            return Ok(hit);
        }
        let map = |e: MbError| match e {
            MbError::RateLimited(after) => EngineError::Busy {
                retry_after: Duration::from_secs(after.unwrap_or(5).clamp(1, 120)),
            },
            _ => EngineError::External {
                provider: "musicbrainz".into(),
            },
        };
        // Two calls, one after the other: the limiter spaces them a second apart.
        let _ahead = self.client.ahead();
        let artists = self
            .client
            .search_artists(&q, SEARCH_LIMIT)
            .await
            .map_err(map)?;
        let albums = self
            .client
            .search_albums(&q, SEARCH_LIMIT)
            .await
            .map_err(map)?;
        let r = MusicSearchResult { artists, albums };
        self.remember(key, &r);
        Ok(r)
    }

    /// Recordings for one text, cached like the rest of the search.
    pub async fn search_tracks_text(&self, text: &str) -> Result<Vec<MusicTrackHit>> {
        let q = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if q.chars().count() < 2 || q.chars().count() > 100 {
            return Err(EngineError::invalid("q", "2 to 100 characters"));
        }
        let key = q.to_lowercase();
        if let Some(hit) = self.tracks.get(&key) {
            return Ok(hit);
        }
        let _ahead = self.client.ahead();
        let r = self
            .client
            .search_recordings(&q, SEARCH_LIMIT)
            .await
            .map_err(mb_err)?;
        self.tracks.put(key, &r);
        Ok(r)
    }
}

impl<T: HttpTransport + 'static> MusicSearch<T> {
    /// The reading of an artist. It runs on its own: it is finished and kept also when whoever asked
    /// gave up, and nobody starts a second one beside it.
    fn read(&self, id: &str) -> watch::Receiver<Reading> {
        let mut reading = self.reading.lock().unwrap_or_else(|e| e.into_inner());
        // A reading that broke off has nobody left who tells: it is started anew.
        if let Some(r) = reading.get(id).filter(|r| r.has_changed().is_ok()) {
            return r.clone();
        }
        let (tell, answer) = watch::channel(Reading::default());
        reading.insert(id.to_owned(), answer.clone());
        let (client, artists) = (Arc::clone(&self.client), Arc::clone(&self.artists));
        let (all, id) = (Arc::clone(&self.reading), id.to_owned());
        tokio::spawn(async move {
            let r = client
                .read_artist(&id, |d| tell.send_modify(|r| r.so_far = Some(d)))
                .await;
            match &r {
                Ok(Some((d, extent))) => {
                    artists.put(&id, d.clone(), *extent).await;
                    if *extent == Extent::Some {
                        artists.leave_alone(&id, ARTIST_COOL);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    let named = match e {
                        MbError::RateLimited(Some(s)) => Duration::from_secs((*s).min(120)),
                        _ => Duration::ZERO,
                    };
                    artists.leave_alone(&id, named.max(ARTIST_COOL));
                }
            }
            all.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            tell.send_modify(|t| t.end = Some(r));
        });
        answer
    }

    fn resting(left: Duration) -> MbError {
        MbError::RateLimited(Some(left.as_secs() + 1))
    }

    /// An artist with all their albums; an error as long as only some of them could be read.
    async fn artist(&self, id: String) -> std::result::Result<Option<MusicArtistDetail>, MbError> {
        if !is_uuid(&id) {
            return Ok(None);
        }
        let kept = self
            .artists
            .get(&id)
            .await
            .filter(|k| k.extent != Extent::Some);
        if let Some(k) = kept.as_ref().filter(|k| k.fresh()) {
            return Ok(Some(k.detail.clone()));
        }
        let old = |e: MbError| kept.map(|k| Some(k.detail)).ok_or(e);
        if let Some(left) = self.artists.cooling(&id) {
            return old(Self::resting(left));
        }
        let mut answer = self.read(&id);
        let end = match answer.wait_for(|r| r.end.is_some()).await {
            Ok(r) => r.end.clone(),
            Err(_) => None,
        };
        match end.unwrap_or(Err(MbError::Network)) {
            Ok(Some((_, Extent::Some))) => old(MbError::RateLimited(None)),
            Ok(r) => Ok(r.map(|(d, _)| d)),
            Err(e) => old(e),
        }
    }

    async fn so_far(&self, id: String) -> std::result::Result<Option<ArtistSoFar>, MbError> {
        if !is_uuid(&id) {
            return Ok(None);
        }
        let kept = self.artists.get(&id).await;
        let known = |k: KeptArtist, reading: bool| {
            let whole = k.whole();
            Ok(Some(ArtistSoFar {
                detail: k.detail,
                whole,
                reading: reading && !whole,
            }))
        };
        if let Some(k) = kept.as_ref().filter(|k| k.fresh()) {
            return known(k.clone(), false);
        }
        if let Some(left) = self.artists.cooling(&id) {
            return kept.map_or(Err(Self::resting(left)), |k| known(k, false));
        }
        let mut answer = self.read(&id);
        if let Some(k) = kept {
            return known(k, true);
        }
        let now = match answer
            .wait_for(|r| r.so_far.is_some() || r.end.is_some())
            .await
        {
            Ok(r) => r.clone(),
            Err(_) => return Err(MbError::Network),
        };
        Ok(match (now.end, now.so_far) {
            (Some(r), _) => r?.map(|(detail, extent)| ArtistSoFar {
                detail,
                whole: extent == Extent::All,
                reading: false,
            }),
            (None, so_far) => so_far.map(|detail| ArtistSoFar {
                detail,
                whole: false,
                reading: true,
            }),
        })
    }
}

impl<T: HttpTransport + 'static> MusicCatalog for MusicSearch<T> {
    fn search(&self, text: &str) -> CatalogFut<'_> {
        let text = text.to_owned();
        Box::pin(async move { self.search_text(&text).await })
    }
    fn search_tracks(&self, text: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        let text = text.to_owned();
        Box::pin(async move { self.search_tracks_text(&text).await })
    }
    fn album_detail(&self, release_group: &str) -> CatalogAnswer<'_, Option<MusicAlbumDetail>> {
        let id = release_group.to_ascii_lowercase();
        Box::pin(async move {
            if let Some(d) = self.albums.get(&id) {
                return Ok(Some(d));
            }
            let d = self.client.album_detail(&id).await.map_err(mb_err)?;
            if let Some(d) = &d {
                self.albums.put(id, d);
            }
            Ok(d)
        })
    }
    fn artist_detail(&self, artist: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        let id = artist.to_ascii_lowercase();
        Box::pin(async move { self.artist(id).await.map_err(mb_err) })
    }
    fn artist_so_far(&self, artist: &str) -> CatalogAnswer<'_, Option<ArtistSoFar>> {
        let id = artist.to_ascii_lowercase();
        Box::pin(async move { self.so_far(id).await.map_err(mb_err) })
    }
}

/// The track count and length of the usual edition inside a browse answer of `/ws/2/release`.
pub fn pick_edition(v: &serde_json::Value) -> Option<AlbumTracks> {
    struct Ed {
        count: u32,
        ms: u64,
        complete: bool,
        official: bool,
        title: String,
        artist: Option<String>,
        year: Option<i32>,
    }
    let mut eds: Vec<Ed> = Vec::new();
    for r in v["releases"].as_array().into_iter().flatten() {
        let mut count = 0u32;
        let mut ms = 0u64;
        let mut complete = true;
        for m in r["media"].as_array().into_iter().flatten() {
            // A data or video medium is no part of the music.
            if m["format"]
                .as_str()
                .is_some_and(|f| f.contains("DVD-Video"))
            {
                continue;
            }
            for t in m["tracks"].as_array().into_iter().flatten() {
                count += 1;
                match t["length"].as_u64().filter(|l| *l > 0) {
                    Some(l) => ms += l,
                    None => complete = false,
                }
            }
        }
        if count == 0 {
            continue;
        }
        eds.push(Ed {
            count,
            ms,
            complete,
            official: r["status"].as_str() == Some("Official"),
            title: non_empty(&r["title"]).unwrap_or_default(),
            artist: r["artist-credit"]
                .as_array()
                .and_then(|c| c.first())
                .and_then(|c| non_empty(&c["name"]).or_else(|| non_empty(&c["artist"]["name"]))),
            year: year_of(r["date"].as_str()),
        });
    }
    // Official releases decide when there are any.
    if eds.iter().any(|e| e.official) {
        eds.retain(|e| e.official);
    }
    let mut best: Option<(u32, usize)> = None;
    for e in &eds {
        let n = eds.iter().filter(|o| o.count == e.count).count();
        // Most releases agree; a tie goes to the smaller count (bonus tracks are extras).
        if best.is_none_or(|(c, k)| n > k || (n == k && e.count < c)) {
            best = Some((e.count, n));
        }
    }
    let (count, _) = best?;
    let same = || eds.iter().filter(|e| e.count == count);
    let pick = same().find(|e| e.complete).or_else(|| same().next())?;
    Some(AlbumTracks {
        title: pick.title.clone(),
        artist: pick.artist.clone(),
        year: pick.year,
        track_count: pick.count,
        total_ms: if pick.complete { pick.ms } else { 0 },
    })
}

impl<T: HttpTransport + 'static> MusicAlbumInfo for MusicSearch<T> {
    fn artist_albums(&self, artist: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        MusicCatalog::artist_detail(self, artist)
    }
    fn track_facts(&self, recording: &str) -> CatalogAnswer<'_, Option<TrackFacts>> {
        let id = recording.to_ascii_lowercase();
        Box::pin(async move { self.client.lookup_recording(&id).await.map_err(mb_err) })
    }
    fn tracks(&self, release_group: &str) -> AlbumFut<'_> {
        let rg = release_group.to_ascii_lowercase();
        Box::pin(async move {
            self.client.album_tracks(&rg).await.map_err(|e| match e {
                MbError::RateLimited(after) => EngineError::Busy {
                    retry_after: Duration::from_secs(after.unwrap_or(5).clamp(1, 120)),
                },
                _ => EngineError::External {
                    provider: "musicbrainz".into(),
                },
            })
        })
    }
}

/// How long the new releases of a batch of artists are reused.
const RELEASES_TTL: Duration = Duration::from_secs(6 * 3600);

impl<T: HttpTransport> MusicBrainzClient<T> {
    /// Albums, EPs and singles first released on or after `since` (`YYYY-MM-DD`) by any of these
    /// artists (live, compilation and remix releases left out). One search for the whole batch.
    pub async fn recent_releases(
        &self,
        artists: &[String],
        since: &str,
    ) -> std::result::Result<Vec<MusicNewRelease>, MbError> {
        let ids: Vec<String> = artists
            .iter()
            .filter(|i| is_uuid(i))
            .map(|i| i.to_ascii_lowercase())
            .take(NEW_RELEASE_BATCH)
            .collect();
        let bad_date = since.len() != 10
            || !since.char_indices().all(|(i, c)| {
                if i == 4 || i == 7 {
                    c == '-'
                } else {
                    c.is_ascii_digit()
                }
            });
        if ids.is_empty() || bad_date {
            return Ok(Vec::new());
        }
        let who = ids
            .iter()
            .map(|i| format!("arid:{i}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let lucene = format!(
            "({who}) AND firstreleasedate:[{since} TO 2999-12-31] \
             AND (primarytype:album OR primarytype:ep OR primarytype:single) \
             AND NOT secondarytype:compilation AND NOT secondarytype:live \
             AND NOT secondarytype:remix"
        );
        let v = self.search_n("release-group", &lucene, 100).await?;
        let mut out: Vec<MusicNewRelease> = Vec::new();
        for x in v["release-groups"].as_array().into_iter().flatten() {
            let Some(mbid) = x["id"].as_str().filter(|i| is_uuid(i)) else {
                continue;
            };
            let mbid = mbid.to_ascii_lowercase();
            let Some(date) = x["first-release-date"]
                .as_str()
                .filter(|d| d.len() == 10 && *d >= since)
            else {
                continue;
            };
            // The credited artist that is one of ours.
            let credit = x["artist-credit"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|c| {
                    c["artist"]["id"]
                        .as_str()
                        .is_some_and(|a| ids.iter().any(|i| i.eq_ignore_ascii_case(a)))
                });
            let Some(credit) = credit else { continue };
            let Some(title) = non_empty(&x["title"]) else {
                continue;
            };
            if out.iter().any(|o| o.mbid == mbid) {
                continue;
            }
            out.push(MusicNewRelease {
                cover_url: format!("/swiftly/v1/music/cover/release-group/{mbid}"),
                mbid,
                title,
                artist: non_empty(&credit["name"]).or_else(|| non_empty(&credit["artist"]["name"])),
                artist_mbid: credit["artist"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
                primary_type: non_empty(&x["primary-type"]),
                released_on: date.to_owned(),
            });
        }
        out.sort_by(|a, b| {
            b.released_on
                .cmp(&a.released_on)
                .then(a.title.cmp(&b.title))
        });
        Ok(out)
    }
}

/// An answer older than this is not shown any more, not even when MusicBrainz is down.
const RELEASES_STALE_MAX: Duration = Duration::from_secs(7 * 24 * 3600);
/// After a 429 or 503 nobody asks MusicBrainz again for at least this long.
const RELEASES_COOLDOWN_MIN: u64 = 60;
const RELEASES_COOLDOWN_MAX: u64 = 3600;

/// One cached batch: the answer, the day it reaches back to, and when it was fetched.
struct ReleaseEntry {
    at: Instant,
    since: String,
    items: Vec<MusicNewRelease>,
}

/// The "Neu erschienen" source: [`MusicBrainzClient::recent_releases`] behind a server-side cache.
/// A batch of artists is asked once in [`RELEASES_TTL`] however often the page is opened and
/// whatever number of days it asks for (the cache keeps the longest reach and cuts to the asked
/// day). Visits at the same time share one question. After a 429 or 503 nothing goes to
/// MusicBrainz until its `Retry-After` has passed; meanwhile (and when MusicBrainz fails) the
/// last answer up to [`RELEASES_STALE_MAX`] old is served, so a page visit never shows an error
/// while there is something to show.
pub struct NewReleases<T> {
    client: MusicBrainzClient<T>,
    cache: Mutex<HashMap<String, ReleaseEntry>>,
    /// One question at a time.
    flight: tokio::sync::Mutex<()>,
    cooldown_until: Mutex<Option<Instant>>,
}

impl<T: HttpTransport> NewReleases<T> {
    pub fn new(client: MusicBrainzClient<T>) -> Self {
        NewReleases {
            client,
            cache: Mutex::new(HashMap::new()),
            flight: tokio::sync::Mutex::new(()),
            cooldown_until: Mutex::new(None),
        }
    }

    /// The cached answer for `key` cut to `since`: `fresh` only inside the TTL; a stale one only
    /// inside the stale limit. An entry that reaches back less far than `since` is no answer.
    fn lookup(&self, key: &str, since: &str, fresh: bool) -> Option<Vec<MusicNewRelease>> {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let e = c.get(key)?;
        let limit = if fresh {
            RELEASES_TTL
        } else {
            RELEASES_STALE_MAX
        };
        (e.at.elapsed() < limit && e.since.as_str() <= since).then(|| {
            e.items
                .iter()
                .filter(|r| r.released_on.as_str() >= since)
                .cloned()
                .collect()
        })
    }

    fn cooling(&self) -> Option<Duration> {
        let until = (*self
            .cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner()))?;
        until.checked_duration_since(Instant::now())
    }

    pub async fn recent_releases(
        &self,
        mut artists: Vec<String>,
        since: String,
    ) -> Result<Vec<MusicNewRelease>> {
        artists.sort();
        artists.dedup();
        artists.truncate(NEW_RELEASE_BATCH);
        let key = artists.join(",");
        if let Some(hit) = self.lookup(&key, &since, true) {
            return Ok(hit);
        }
        let _one_at_a_time = self.flight.lock().await;
        // Someone else may have asked while this call waited.
        if let Some(hit) = self.lookup(&key, &since, true) {
            return Ok(hit);
        }
        if let Some(wait) = self.cooling() {
            return self
                .lookup(&key, &since, false)
                .ok_or(EngineError::Busy { retry_after: wait });
        }
        let found = match self.client.recent_releases(&artists, &since).await {
            Ok(found) => found,
            Err(e) => {
                let err = match e {
                    MbError::RateLimited(after) => {
                        let secs = after
                            .unwrap_or(120)
                            .clamp(RELEASES_COOLDOWN_MIN, RELEASES_COOLDOWN_MAX);
                        *self
                            .cooldown_until
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(Instant::now() + Duration::from_secs(secs));
                        EngineError::Busy {
                            retry_after: Duration::from_secs(secs),
                        }
                    }
                    _ => EngineError::External {
                        provider: "musicbrainz".into(),
                    },
                };
                return self.lookup(&key, &since, false).ok_or(err);
            }
        };
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() >= SEARCH_CACHE_MAX {
            c.retain(|_, e| e.at.elapsed() < RELEASES_STALE_MAX);
            if c.len() >= SEARCH_CACHE_MAX {
                c.clear();
            }
        }
        c.insert(
            key,
            ReleaseEntry {
                at: Instant::now(),
                since,
                items: found.clone(),
            },
        );
        Ok(found)
    }
}

impl<T: HttpTransport + 'static> NewReleaseCatalog for NewReleases<T> {
    fn recent(&self, artist_mbids: Vec<String>, since: String) -> ReleasesFut<'_> {
        Box::pin(async move { self.recent_releases(artist_mbids, since).await })
    }
}

/// What one pass did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MbPass {
    pub requests: u32,
    pub found: u32,
    pub from_cache: u32,
    /// MusicBrainz was unreachable or asked to slow down, or the window closed: the rest waits.
    pub stopped: bool,
}

/// Unix ms until which MusicBrainz is left alone (shared by every background pass).
pub(crate) fn mb_paused_until(env: &MetaEnv) -> i64 {
    env.settings
        .get(PAUSE_KEY)
        .ok()
        .flatten()
        .and_then(|v| v["until"].as_i64())
        // Written while the clock ran ahead: no pause is that long.
        .filter(|until| *until <= (env.clock)().saturating_add(PAUSE_MAX_MS))
        .unwrap_or(0)
}

/// After a 429 or 503: the server's `Retry-After`, else one hour, doubling up to a day.
pub(crate) fn mb_pause(env: &MetaEnv, retry_after: Option<u64>) {
    let now = (env.clock)();
    let prev = env
        .settings
        .get(PAUSE_KEY)
        .ok()
        .flatten()
        .and_then(|v| v["step_ms"].as_i64())
        .unwrap_or(0);
    let step = if prev <= 0 {
        PAUSE_FIRST_MS
    } else {
        (prev * 2).min(PAUSE_MAX_MS)
    };
    let wait = retry_after
        .map_or(step, |s| {
            i64::try_from(s).unwrap_or(i64::MAX).saturating_mul(1000)
        })
        .clamp(1000, PAUSE_MAX_MS);
    let _ = env.settings.set(
        PAUSE_KEY,
        serde_json::json!({ "until": now + wait, "step_ms": step }),
        now,
    );
    tracing::warn!(
        minutes = wait / 60_000,
        "MusicBrainz asked to slow down: paused"
    );
}

pub(crate) fn mb_unpause(env: &MetaEnv) {
    if env.settings.get(PAUSE_KEY).ok().flatten().is_some() {
        let _ = env.settings.remove(PAUSE_KEY);
    }
}

pub struct MusicBrainzJob<T> {
    env: MetaEnv,
    client: MusicBrainzClient<T>,
}

fn cache_key(kind: &str, name: &str) -> String {
    let h = blake3::hash(name.as_bytes()).to_hex();
    format!("mb.{kind}.{}", &h.as_str()[..24])
}

impl<T: HttpTransport> MusicBrainzJob<T> {
    pub fn new(env: MetaEnv, client: MusicBrainzClient<T>) -> Self {
        MusicBrainzJob { env, client }
    }

    fn has(row: &ItemRow, p: Provider) -> bool {
        row.provider_ids.iter().any(|(q, _)| *q == p)
    }

    /// Stores a looked-up id as an unsure one; a tag id or a manual match is never replaced (the
    /// database decides in one statement, so a rescan in between can not lose either).
    fn set_ref(&self, item: Id, provider: Provider, id: &str) {
        let r = self.env.refs.set_if_unsure(ProviderRef {
            item_id: item,
            provider,
            external_id: id.to_owned(),
            confidence: Some(LOOKUP_CONFIDENCE),
            fetched_at: (self.env.clock)(),
        });
        if let Err(e) = r {
            tracing::warn!(error = %e, "MusicBrainz id not stored");
        }
    }

    /// Unix ms until which MusicBrainz is left alone.
    fn paused_until(&self) -> i64 {
        mb_paused_until(&self.env)
    }

    /// After a 429 or 503: the server's `Retry-After`, else one hour, doubling up to a day.
    fn pause(&self, retry_after: Option<u64>) {
        mb_pause(&self.env, retry_after);
    }

    fn unpause(&self) {
        mb_unpause(&self.env);
    }

    /// The cached answer for `key`: `Some(Some(value))` a hit, `Some(None)` a fresh miss.
    fn cached(&self, key: &str) -> Option<Option<serde_json::Value>> {
        let v = self.env.settings.get(key).ok().flatten()?;
        match v.get("miss_at").and_then(serde_json::Value::as_i64) {
            Some(at) if (self.env.clock)() - at < MISS_TTL_MS => Some(None),
            Some(_) => None,
            None => Some(Some(v)),
        }
    }

    fn remember(&self, key: &str, value: serde_json::Value) {
        let _ = self.env.settings.set(key, value, (self.env.clock)());
    }

    fn miss(&self) -> serde_json::Value {
        serde_json::json!({ "miss_at": (self.env.clock)() })
    }

    /// Looks up at most `budget` names. `allowed` is asked before each request; when it says no
    /// (the night window is over, somebody plays) the pass stops.
    pub async fn run_pass(
        &self,
        budget: u32,
        allowed: &(dyn Fn() -> bool + Sync),
    ) -> Result<MbPass> {
        let mut pass = MbPass::default();
        if (self.env.clock)() < self.paused_until() {
            pass.stopped = true;
            return Ok(pass);
        }
        for kind in [ItemKind::Artist, ItemKind::Album] {
            let mut start = 0u32;
            loop {
                let page = self.env.items.query(&ItemQuery {
                    kinds: vec![kind],
                    hide_missing: true,
                    start,
                    limit: 200,
                    ..ItemQuery::default()
                })?;
                let n = page.items.len() as u32;
                for row in &page.items {
                    if pass.requests >= budget || !allowed() {
                        pass.stopped = pass.stopped || pass.requests < budget;
                        return Ok(pass);
                    }
                    let r = match kind {
                        ItemKind::Artist => self.artist(row, &mut pass).await,
                        _ => self.album(row, &mut pass).await,
                    };
                    if let Err(e) = r {
                        if let MbError::RateLimited(after) = e {
                            self.pause(after);
                        }
                        if e.transient() {
                            tracing::warn!(error = %e, "MusicBrainz is busy, the rest waits");
                            pass.stopped = true;
                            return Ok(pass);
                        }
                        tracing::warn!(error = %e, "MusicBrainz answer skipped");
                    }
                }
                if n < 200 {
                    break;
                }
                start += n;
            }
        }
        Ok(pass)
    }

    async fn artist(&self, row: &ItemRow, pass: &mut MbPass) -> std::result::Result<(), MbError> {
        if Self::has(row, Provider::MusicBrainzArtist) {
            return Ok(());
        }
        let key = cache_key("artist", &norm(&row.title));
        match self.cached(&key) {
            Some(None) => return Ok(()),
            Some(Some(v)) => {
                if let Some(id) = v["id"].as_str() {
                    self.set_ref(row.id, Provider::MusicBrainzArtist, id);
                    pass.from_cache += 1;
                }
                return Ok(());
            }
            None => {}
        }
        pass.requests += 1;
        let found = self.client.find_artist(&row.title).await?;
        self.unpause();
        match found {
            Some(id) => {
                self.remember(&key, serde_json::json!({ "id": id }));
                self.set_ref(row.id, Provider::MusicBrainzArtist, &id);
                pass.found += 1;
            }
            // Nothing sure, or several artists of that name: a miss.
            None => self.remember(&key, self.miss()),
        }
        Ok(())
    }

    async fn album(&self, row: &ItemRow, pass: &mut MbPass) -> std::result::Result<(), MbError> {
        // A release id from a tag is the answer already.
        if Self::has(row, Provider::MusicBrainzAlbum) {
            return Ok(());
        }
        let Some(artist) = row
            .parent_id
            .and_then(|p| self.env.items.by_id(p).ok().flatten())
            .filter(|a| a.kind == ItemKind::Artist)
        else {
            return Ok(());
        };
        let hint = row
            .provider_ids
            .iter()
            .find(|(p, _)| *p == Provider::MusicBrainzReleaseGroup)
            .map(|(_, v)| v.clone());
        let key = cache_key(
            "album",
            &format!(
                "{}\n{}\n{}",
                norm(&artist.title),
                norm(&row.title),
                hint.as_deref().unwrap_or("")
            ),
        );
        let apply = |s: &Self, album: &str, rg: Option<&str>| {
            s.set_ref(row.id, Provider::MusicBrainzAlbum, album);
            if let Some(rg) = rg {
                s.set_ref(row.id, Provider::MusicBrainzReleaseGroup, rg);
            }
        };
        match self.cached(&key) {
            Some(None) => return Ok(()),
            Some(Some(v)) => {
                if let Some(id) = v["id"].as_str() {
                    apply(self, id, v["rg"].as_str());
                    pass.from_cache += 1;
                }
                return Ok(());
            }
            None => {}
        }
        pass.requests += 1;
        let found = self
            .client
            .find_album(&artist.title, &row.title, hint.as_deref())
            .await?;
        self.unpause();
        match found {
            Some((id, rg)) => {
                self.remember(&key, serde_json::json!({ "id": id, "rg": rg }));
                apply(self, &id, rg.as_deref());
                pass.found += 1;
            }
            None => self.remember(&key, self.miss()),
        }
        Ok(())
    }
}
