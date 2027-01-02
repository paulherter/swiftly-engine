//! MusicBrainz ids for artists and albums (no key needed). The ids come from the file tags first
//! (the scanner stores them); only an artist or album that has none is looked up by name, and only
//! when the caller says the window is open. MusicBrainz rules: at most one request a second, a
//! User-Agent that names the program and its version, a fixed host over https, answers cached
//! (a hit for good, a miss for 30 days) so the same name is never asked twice.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::collections::{HashMap, HashSet};

use engine_domain::music_requests::{
    AlbumFut, AlbumTrackLine, AlbumTracks, ArtistSoFar, CatalogAnswer, CatalogFut,
    MusicAlbumDetail, MusicAlbumHit, MusicAlbumInfo, MusicArtistDetail, MusicArtistHit,
    MusicCatalog, MusicNewRelease, MusicSearchResult, MusicTrackHit, NEW_RELEASE_BATCH,
    NewReleaseCatalog, ReleasesFut, SearchSoFar, SongPlace, TrackFacts,
};
use engine_domain::namesakes::{ARTIST_LOOKUP_CONFIDENCE, ArtistFix, artist_part};
use engine_domain::outside_match::{closeness, misses_a_word};
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, ItemRow, Provider, ProviderRef, Result};
use serde::{Deserialize, Serialize};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};
use tokio::sync::watch;

use crate::job::MetaEnv;
use crate::mb_line::{Line, Rank, Urgency};
use crate::namesakes::{Called, Held};
use crate::stock::{Stock, unix_now};

/// The one host this module talks to.
pub const MB_HOST: &str = "musicbrainz.org";
/// Where the covers come from; only the engine's cover proxy talks to it, never the page.
pub const CAA_HOST: &str = "coverartarchive.org";
const USER_AGENT: &str = concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION"));
const MAX_BYTES: usize = 1024 * 1024;
/// A page of a hundred recordings with their releases.
const SONGS_MAX_BYTES: usize = 5 * 1024 * 1024;
/// Release groups per MusicBrainz page, and the most that are read of one artist.
const ARTIST_PAGE: usize = 100;
const ARTIST_ALBUMS_MAX: usize = 1500;
/// The longest "slow down" wait (seconds) that is waited out instead of passed on.
const RETRY_WAIT_MAX: u64 = 2;
/// So often a question somebody waits for is asked in all while MusicBrainz sheds it.
const TRIES: u32 = 6;
/// A page of 25 releases with every track.
const ALBUM_MAX_BYTES: usize = 6 * 1024 * 1024;
const MISS_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
/// A name matches only when MusicBrainz scores it at least this high.
pub(crate) const MIN_SCORE: i64 = 90;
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
    fn names_a_time(self) -> bool {
        matches!(self, MbError::RateLimited(_))
    }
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
    line: Arc<Line>,
    /// How urgent what this client asks is when nobody says otherwise.
    usual: Urgency,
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
    /// In the one line of this program; see [`Line`].
    pub fn new(transport: T) -> Self {
        MusicBrainzClient {
            transport,
            line: Line::shared(),
            usual: Urgency::Search,
        }
    }

    /// `per_second` above 1 is for tests only.
    #[doc(hidden)]
    pub fn with_rate(transport: T, per_second: u32) -> Self {
        MusicBrainzClient {
            transport,
            line: Arc::new(Line::new(per_second)),
            usual: Urgency::Search,
        }
    }

    /// How urgent the questions of this client are.
    #[must_use]
    pub fn at(mut self, usual: Urgency) -> Self {
        self.usual = usual;
        self
    }

    /// Somebody more important waits for `work` as well.
    pub(crate) fn raise(&self, work: &Rank, to: Urgency) {
        self.line.raise(work, to);
    }

    async fn search(
        &self,
        entity: &str,
        query: &str,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.search_n(entity, query, 5).await
    }

    /// Recordings by a query in the words of MusicBrainz, as it orders them. Last in the line, but it waits out a short refusal:
    /// with thousands of songs every second search would be lost else.
    pub(crate) async fn recordings(
        &self,
        query: &str,
        limit: u32,
    ) -> std::result::Result<Vec<MusicTrackHit>, MbError> {
        let rank = Urgency::Background.into();
        Ok(track_hits(
            &self.search_for(&rank, "recording", query, limit).await?,
        ))
    }

    pub(crate) async fn search_n(
        &self,
        entity: &str,
        query: &str,
        limit: u32,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.get_json(Self::search_url(entity, query, limit)?, MAX_BYTES)
            .await
    }

    /// A search somebody waits for.
    async fn search_for(
        &self,
        rank: &Rank,
        entity: &str,
        query: &str,
        limit: u32,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.get_json_patient(Self::search_url(entity, query, limit)?, MAX_BYTES, rank)
            .await
    }

    fn search_url(entity: &str, query: &str, limit: u32) -> std::result::Result<Url, MbError> {
        let mut url =
            Url::parse(&format!("https://{MB_HOST}/ws/2/{entity}")).map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("query", query)
            .append_pair("fmt", "json")
            .append_pair("limit", &limit.to_string());
        Ok(url)
    }

    /// For somebody who waits. MusicBrainz sheds searches for everybody when it is busy and names a
    /// second as the pause; an address is turned away when the whole traffic of the network is a bit
    /// above one a second. Both are waited out, in the line again, when the wait is short. Background
    /// work keeps [`Self::get_json`] and pauses instead.
    pub(crate) async fn get_json_patient(
        &self,
        url: Url,
        max_bytes: usize,
        rank: &Rank,
    ) -> std::result::Result<serde_json::Value, MbError> {
        self.line
            .once(url.as_str(), rank, || async {
                let mut left = TRIES;
                loop {
                    left -= 1;
                    self.line.turn(rank).await;
                    match self.fetch(url.clone(), max_bytes).await {
                        Err(MbError::RateLimited(after))
                            if left > 0 && after.unwrap_or(1) <= RETRY_WAIT_MAX =>
                        {
                            let wait = Duration::from_secs(after.unwrap_or(1).max(1));
                            tokio::time::sleep(wait).await;
                        }
                        r => return r,
                    }
                }
            })
            .await
    }

    pub(crate) async fn get_json(
        &self,
        url: Url,
        max_bytes: usize,
    ) -> std::result::Result<serde_json::Value, MbError> {
        let rank = Rank::from(self.usual);
        self.line
            .once(url.as_str(), &rank, || async {
                self.line.turn(&rank).await;
                self.fetch(url.clone(), max_bytes).await
            })
            .await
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

    /// The release id and release group id of the album of this artist. Releases of one release
    /// group are the same album (editions); two groups with the name are ambiguous, unless the
    /// album already carries a release group id from a tag (`hint_group`), which decides. Of an
    /// artist with an id only their own releases count, not those of others of that name.
    pub async fn find_album(
        &self,
        artist: &str,
        artist_id: Option<&str>,
        album: &str,
        hint_group: Option<&str>,
    ) -> std::result::Result<Option<(String, Option<String>)>, MbError> {
        let lucene = match artist_id.filter(|i| is_uuid(i)) {
            Some(id) => format!("release:{} AND arid:{id}", phrase(album)),
            None => format!("release:{} artist:{}", phrase(album), phrase(artist)),
        };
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
pub(crate) fn lucene_escape(s: &str) -> String {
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

fn track_hits(v: &serde_json::Value) -> Vec<MusicTrackHit> {
    let all = v["recordings"].as_array().into_iter().flatten();
    all.filter_map(track_hit).collect()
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
        let rank = Rank::from(Urgency::Page);
        let Some(a) = self.release_group_at(release_group, Some(&rank)).await? else {
            return Ok(None);
        };
        let mut url =
            Url::parse(&format!("https://{MB_HOST}/ws/2/release")).map_err(|_| MbError::Parse)?;
        url.query_pairs_mut()
            .append_pair("release-group", &a.mbid)
            .append_pair("inc", "recordings+artist-credits")
            .append_pair("fmt", "json")
            .append_pair("limit", "25");
        let v = self.get_json_patient(url, ALBUM_MAX_BYTES, &rank).await?;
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
        rank: &Rank,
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
            let v = match self.get_json_patient(url, MAX_BYTES, rank).await {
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
            rank.first_part_is_there();
            if let Some(artist) = &artist {
                so_far(discography(artist.clone(), albums.clone()));
            }
        };
        let artist = match artist {
            Some(a) => a,
            None => match self.artist_facts(&id, rank).await? {
                Some(a) => a,
                None => return Ok(None),
            },
        };
        Ok(Some((discography(artist, albums), extent)))
    }

    async fn artist_facts(
        &self,
        id: &str,
        rank: &Rank,
    ) -> std::result::Result<Option<MusicArtistHit>, MbError> {
        let mut url = Url::parse(&format!("https://{MB_HOST}/ws/2/artist/{id}"))
            .map_err(|_| MbError::Parse)?;
        url.query_pairs_mut().append_pair("fmt", "json");
        match self.get_json_patient(url, MAX_BYTES, rank).await {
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

/// The hits of an artist search.
fn artist_hits(v: &serde_json::Value) -> Vec<MusicArtistHit> {
    v["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let id = x["id"].as_str().filter(|i| is_uuid(i))?;
            artist_of(x, &id.to_ascii_lowercase())
        })
        .collect()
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
        Ok(artist_hits(&v))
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
        self.release_group_at(id, None).await
    }

    /// `waited`: somebody waits for it, so a short "slow down" is waited out.
    async fn release_group_at(
        &self,
        id: &str,
        waited: Option<&Rank>,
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
        let asked = match waited {
            Some(rank) => self.get_json_patient(url, MAX_BYTES, rank).await,
            None => self.get_json(url, MAX_BYTES).await,
        };
        let v = match asked {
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
const ALBUM_TTL: Duration = Duration::from_secs(24 * 3600);
const SEARCH_CACHE_MAX: usize = 256;
const SEARCH_LIMIT: u32 = 8;

/// The request search: artists and albums for one text, songs, and the pages of both. What was found
/// is kept, so the same text is not asked twice inside [`SEARCH_TTL`] and stands for a month while a
/// newer answer is fetched.
pub struct MusicSearch<T> {
    client: Arc<MusicBrainzClient<T>>,
    found: Arc<Found>,
    tracks: Arc<Stock<Vec<MusicTrackHit>>>,
    albums: Arc<Stock<MusicAlbumDetail>>,
    artists: Arc<Shelf>,
    /// The artists being read right now; whoever wants one of them waits for that reading.
    reading: UnderWay<Reading>,
    /// The texts being looked for right now.
    looking: UnderWay<Look>,
}

/// What is being asked right now, how far it is and how urgent.
type UnderWay<V> = Arc<Mutex<HashMap<String, (watch::Receiver<V>, Rank)>>>;

/// What the searches found. Only in memory: the words of a search are not written down.
struct Found {
    artists: Stock<Vec<MusicArtistHit>>,
    albums: Stock<Vec<MusicAlbumHit>>,
}

/// Words for a search that takes them as they are: signs of the query language would change it.
pub(crate) fn plain_words(s: &str) -> String {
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

/// A page of the search for recordings. The songs and the artists of a search ask with the same
/// address, so the line to MusicBrainz asks it once.
pub(crate) fn recordings_url(
    query: &str,
    offset: usize,
    words: bool,
) -> std::result::Result<Url, MbError> {
    let mut url =
        Url::parse(&format!("https://{MB_HOST}/ws/2/recording")).map_err(|_| MbError::Parse)?;
    url.query_pairs_mut()
        .append_pair("query", query)
        .append_pair("fmt", "json")
        .append_pair("limit", &SONG_PAGE.to_string())
        .append_pair("offset", &offset.to_string());
    if words {
        url.query_pairs_mut().append_pair("dismax", "true");
    }
    Ok(url)
}

/// Recordings per page of a search.
pub(crate) const SONG_PAGE: usize = 100;

/// Asks for the recordings with every word in their title or in the name of who made it that came out on
/// a single and on an album. The search has no idea what people listen to and names a hundred covers of a famous song
/// before the song; what is on both is nearly always what people know. `loose`: with a slip or two allowed.
pub(crate) fn song_query(text: &str, loose: bool) -> String {
    let words = if loose {
        loose_words(text)
    } else {
        let all = text.split(|c: char| !c.is_alphanumeric());
        let all: Vec<String> = all
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect();
        all.join(" ")
    };
    let words = words.split(' ').filter(|w| !w.is_empty());
    let mut all: Vec<String> = words
        .map(|w| format!("(recording:{w} OR artist:{w})"))
        .collect();
    let on = ["status:official", "primarytype:single", "primarytype:album"];
    all.extend(on.map(str::to_owned));
    all.join(" AND ")
}

/// Three words and more are mostly a song, alone or with who sings it; so is "A - B".
fn looks_like_a_song(text: &str) -> bool {
    let words = text.split_whitespace();
    words.filter(|w| w.contains(char::is_alphanumeric)).count() >= 3
        || [" - ", " – "].iter().any(|dash| text.contains(dash))
}

/// The artists of found songs, the closest to the text first, then who has more of them. The flag:
/// they are not enough, the artists have to be searched for themselves.
fn artists_of_songs(v: &serde_json::Value, text: &str) -> (Vec<MusicArtistHit>, bool) {
    let mut all: Vec<(MusicArtistHit, usize)> = Vec::new();
    let mut said: Vec<&str> = Vec::new();
    for song in v["recordings"].as_array().into_iter().flatten() {
        said.extend(song["title"].as_str());
        for credit in song["artist-credit"].as_array().into_iter().flatten() {
            let a = &credit["artist"];
            let (Some(id), Some(name)) = (a["id"].as_str(), a["name"].as_str()) else {
                continue;
            };
            said.push(name);
            if let Some((_, n)) = all.iter_mut().find(|(h, _)| h.mbid == id) {
                *n += 1;
            } else if is_uuid(id) {
                let hit = MusicArtistHit {
                    mbid: id.to_owned(),
                    name: name.to_owned(),
                    disambiguation: a["disambiguation"].as_str().map(str::to_owned),
                    country: None,
                };
                all.push((hit, 1));
            }
        }
    }
    let wanted = norm(text);
    let short = all.is_empty()
        || misses_a_word(text, said.iter().copied())
        || all.iter().any(|(h, _)| norm(&h.name) == wanted);
    all.sort_by_cached_key(|(h, n)| std::cmp::Reverse((closeness(text, &h.name, &[]), *n)));
    all.truncate(SINGERS);
    (all.into_iter().map(|(h, _)| h).collect(), short)
}

/// Artists shown for a text that looks like a song: others made a song of that name too.
const SINGERS: usize = 5;

/// A search under way: each half as soon as it is there.
#[derive(Debug, Clone, Default)]
struct Look {
    artists: Option<std::result::Result<Vec<MusicArtistHit>, MbError>>,
    albums: Option<std::result::Result<Vec<MusicAlbumHit>, MbError>>,
    /// The artists so far are those of the songs, the search for artists still runs.
    more_artists: bool,
}

impl Look {
    fn over(&self) -> bool {
        self.artists.is_some() && self.albums.is_some() && !self.more_artists
    }
    fn found(&self) -> MusicSearchResult {
        let artists = self.artists.iter().flatten().flatten();
        let albums = self.albums.iter().flatten().flatten();
        MusicSearchResult {
            artists: artists.cloned().collect(),
            albums: albums.cloned().collect(),
        }
    }
    fn any(&self) -> bool {
        let f = self.found();
        !f.artists.is_empty() || !f.albums.is_empty()
    }
    /// The answer as it stands; an error only when neither half answered.
    fn now(&self) -> std::result::Result<SearchSoFar, MbError> {
        match (&self.artists, &self.albums) {
            (Some(Err(a)), Some(Err(b))) => Err(if b.names_a_time() { *b } else { *a }),
            // Nothing and half of it unasked is not "nobody by that name".
            (Some(Err(e)), _) | (_, Some(Err(e))) if self.over() && !self.any() => Err(*e),
            (a, b) => Ok(SearchSoFar {
                found: self.found(),
                whole: self.over() && matches!((a, b), (Some(Ok(_)), Some(Ok(_)))),
                reading: !self.over(),
            }),
        }
    }
}

/// The typed text as it is kept and asked.
fn typed(text: &str) -> Result<(String, String)> {
    let q = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !(2..=100).contains(&q.chars().count()) {
        return Err(EngineError::invalid("q", "2 to 100 characters"));
    }
    Ok((q.to_lowercase(), q))
}

/// The same words with a slip or two allowed in the longer ones.
pub(crate) fn loose_words(text: &str) -> String {
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty());
    let loose = |w: &str| match w.chars().count() {
        0..=3 => w.to_lowercase(),
        4..=7 => format!("{}~1", w.to_lowercase()),
        _ => format!("{}~2", w.to_lowercase()),
    };
    words.map(loose).collect::<Vec<_>>().join(" ")
}

/// The same for a song: each word in its title or in the name of who made it.
pub(crate) fn misspelled_song(text: &str) -> String {
    let loose = loose_words(text);
    let words = loose.split(' ').filter(|w| !w.is_empty());
    let either = words.map(|w| format!("(recording:{w} OR artist:{w})"));
    either.collect::<Vec<_>>().join(" AND ")
}

/// Something a search finds.
trait Hit: Sized {
    const ENTITY: &'static str;
    fn read(v: &serde_json::Value) -> Vec<Self>;
    fn id(&self) -> &str;
    fn title(&self) -> &str;
    /// Who made it.
    fn by(&self) -> Option<&str> {
        None
    }
    fn misspelled(text: &str) -> String {
        loose_words(text)
    }
}

impl Hit for MusicArtistHit {
    const ENTITY: &'static str = "artist";
    fn read(v: &serde_json::Value) -> Vec<Self> {
        artist_hits(v)
    }
    fn id(&self) -> &str {
        &self.mbid
    }
    fn title(&self) -> &str {
        &self.name
    }
}

impl Hit for MusicAlbumHit {
    const ENTITY: &'static str = "release-group";
    fn read(v: &serde_json::Value) -> Vec<Self> {
        album_hits(v)
    }
    fn id(&self) -> &str {
        &self.mbid
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn by(&self) -> Option<&str> {
        self.artist.as_deref()
    }
}

impl Hit for MusicTrackHit {
    const ENTITY: &'static str = "recording";
    fn read(v: &serde_json::Value) -> Vec<Self> {
        track_hits(v)
    }
    fn id(&self) -> &str {
        &self.mbid
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn by(&self) -> Option<&str> {
        self.artist.as_deref()
    }
    fn misspelled(text: &str) -> String {
        misspelled_song(text)
    }
}

impl<T: HttpTransport> MusicBrainzClient<T> {
    /// The artists for a text. One that looks like a song needs one question less: the songs, which
    /// somebody waits for anyway, say who sings them. `first` hears those while the search for
    /// artists itself still has to be asked.
    async fn look_for_artists(
        &self,
        rank: &Rank,
        text: &str,
        first: impl Fn(Vec<MusicArtistHit>),
    ) -> std::result::Result<Vec<MusicArtistHit>, MbError> {
        if !looks_like_a_song(text) {
            return self.look_for(rank, text).await;
        }
        let url = recordings_url(&song_query(text, false), 0, false)?;
        let singers = match self.get_json_patient(url, SONGS_MAX_BYTES, rank).await {
            Ok(v) => match artists_of_songs(&v, text) {
                (singers, false) => return Ok(singers),
                (singers, true) => singers,
            },
            Err(_) => Vec::new(),
        };
        if !singers.is_empty() {
            first(singers.clone());
        }
        let mut all: Vec<MusicArtistHit> = self.look_for(rank, text).await?;
        let known: HashSet<String> = all.iter().map(|a| a.mbid.clone()).collect();
        // The text is a song: of the artists found by a word of it only those stay who are named in it.
        if !singers.is_empty() {
            let sings = |a: &MusicArtistHit| singers.iter().any(|s| s.mbid == a.mbid);
            all.retain(|a| sings(a) || !misses_a_word(&a.name, [text].into_iter()));
        }
        all.extend(singers.into_iter().filter(|a| !known.contains(&a.mbid)));
        all.sort_by_cached_key(|a| std::cmp::Reverse(closeness(text, &a.name, &[])));
        Ok(all)
    }

    /// A search, the closest first, equally close ones as MusicBrainz put them. It is asked once more
    /// with slips allowed when a typed word is in none of the hits.
    async fn look_for<V: Hit>(
        &self,
        rank: &Rank,
        text: &str,
    ) -> std::result::Result<Vec<V>, MbError> {
        let exact = lucene_escape(text);
        let ask =
            async |q: &str, rank: &Rank| self.search_for(rank, V::ENTITY, q, SEARCH_LIMIT).await;
        let mut all = V::read(&ask(&exact, rank).await?);
        let loose = V::misspelled(text);
        let unknown = {
            let said = all
                .iter()
                .flat_map(|v| [v.title(), v.by().unwrap_or_default()]);
            misses_a_word(text, said)
        };
        if loose.contains('~')
            && unknown
            && let Ok(v) = ask(&loose, &rank.misspelled()).await
        {
            let known: HashSet<String> = all.iter().map(|v| v.id().to_owned()).collect();
            let more = V::read(&v).into_iter();
            all.extend(more.filter(|v| !known.contains(v.id())));
        }
        all.sort_by_cached_key(|v| {
            std::cmp::Reverse(closeness(text, v.title(), v.by().as_slice()))
        });
        all.truncate(SEARCH_LIMIT as usize);
        Ok(all)
    }
}

/// A reading of an artist: the albums of the pages so far, and in the end what became of it.
#[derive(Debug, Clone, Default)]
struct Reading {
    so_far: Option<MusicArtistDetail>,
    end: Option<std::result::Result<Option<(MusicArtistDetail, Extent)>, MbError>>,
}

/// A discography that was read to the end is good for this long; the old one stands while the new one is read.
const ARTIST_TTL: u64 = 24 * 3600;
/// One nobody opens is read again only once a week.
const WARM_TTL: u64 = 7 * 24 * 3600;
/// So long an artist is left alone whose reading failed, if MusicBrainz names no time.
const ARTIST_COOL: Duration = Duration::from_secs(20);
/// The same when MusicBrainz was only busy for the moment.
const A_BREATH: Duration = Duration::from_secs(3);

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
            let _ = tokio::task::spawn_blocking(move || {
                crate::stock::store(&dir, &id, &bytes, crate::stock::FILES_MAX)
            })
            .await;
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
            found: Arc::new(Found {
                artists: Stock::new(SEARCH_TTL),
                albums: Stock::new(SEARCH_TTL),
            }),
            tracks: Arc::new(Stock::new(SEARCH_TTL)),
            albums: Arc::new(Stock::new(ALBUM_TTL)),
            artists: Arc::default(),
            reading: Arc::default(),
            looking: Arc::default(),
        }
    }

    /// Keeps the discographies and the pages of albums in `dir`, so a page is there at once also
    /// after a restart.
    #[must_use]
    pub fn with_shelf(mut self, dir: std::path::PathBuf) -> Self {
        self.albums = Arc::new(Stock::within(ALBUM_TTL, dir.join("albums")));
        self.artists = Arc::new(Shelf {
            dir: Some(dir),
            ..Shelf::default()
        });
        self
    }
}

impl<T: HttpTransport + 'static> MusicSearch<T> {
    /// Looks for a text. Both halves are asked side by side, each tells as soon as it is there, and
    /// the search is finished and kept also when whoever asked gave up. A half that is known is not
    /// asked again.
    fn look(&self, key: &str, text: &str, urgency: Urgency) -> watch::Receiver<Look> {
        let mut looking = self.looking.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((l, rank)) = looking.get(key).filter(|l| l.0.has_changed().is_ok()) {
            self.client.raise(rank, urgency);
            return l.clone();
        }
        let (artists, albums) = (self.found.artists.held(key), self.found.albums.held(key));
        let (tell, answer) = watch::channel(Look::default());
        let rank = Rank::from(urgency);
        looking.insert(key.to_owned(), (answer.clone(), rank.clone()));
        let (client, found) = (Arc::clone(&self.client), Arc::clone(&self.found));
        let (all, key, text) = (Arc::clone(&self.looking), key.to_owned(), text.to_owned());
        tokio::spawn(async move {
            let who = async {
                let r = match artists {
                    Some((a, true)) => Ok(a),
                    _ => {
                        let tell = |a| {
                            tell.send_modify(|l| {
                                l.artists = Some(Ok(a));
                                l.more_artists = true;
                            });
                        };
                        let r = client.look_for_artists(&rank, &text, tell).await;
                        if let Ok(a) = &r {
                            found.artists.put(&key, a).await;
                        }
                        r
                    }
                };
                tell.send_modify(|l| {
                    // Those of the songs stay when the search itself failed.
                    if r.is_ok() || !l.more_artists {
                        l.artists = Some(r);
                    }
                    l.more_artists = false;
                });
            };
            let what = async {
                let r = match albums {
                    Some((a, true)) => Ok(a),
                    _ => {
                        let r = client.look_for::<MusicAlbumHit>(&rank, &text).await;
                        if let Ok(a) = &r {
                            found.albums.put(&key, a).await;
                        }
                        r
                    }
                };
                tell.send_modify(|l| l.albums = Some(r));
            };
            tokio::join!(who, what);
            all.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        });
        answer
    }

    /// Both halves as they are kept, and whether they are young.
    fn kept_search(&self, key: &str) -> Option<(MusicSearchResult, bool)> {
        let (artists, a) = self.found.artists.held(key)?;
        let (albums, b) = self.found.albums.held(key)?;
        Some((MusicSearchResult { artists, albums }, a && b))
    }

    async fn search_until(
        &self,
        text: &str,
        enough: impl Fn(&Look) -> bool,
    ) -> Result<SearchSoFar> {
        let (key, q) = typed(text)?;
        if let Some((found, young)) = self.kept_search(&key) {
            if !young && self.found.artists.may_renew(&key) {
                drop(self.look(&key, &q, Urgency::Background));
            }
            return Ok(SearchSoFar {
                found,
                whole: true,
                reading: false,
            });
        }
        let mut look = self.look(&key, &q, Urgency::Search);
        let now = match look.wait_for(enough).await {
            Ok(l) => l.now(),
            Err(_) => Err(MbError::Network),
        };
        now.map_err(mb_err)
    }

    pub async fn search_text(&self, text: &str) -> Result<MusicSearchResult> {
        Ok(self.search_until(text, Look::over).await?.found)
    }

    /// Recordings for one text, kept like the rest of the search.
    pub async fn search_tracks_text(&self, text: &str) -> Result<Vec<MusicTrackHit>> {
        let (key, q) = typed(text)?;
        let ask = |client: Arc<MusicBrainzClient<T>>, kept: Arc<Stock<_>>, urgency: Urgency| {
            let key = key.clone();
            async move {
                let r = client
                    .look_for::<MusicTrackHit>(&urgency.into(), &q)
                    .await?;
                kept.put(&key, &r).await;
                Ok::<_, MbError>(r)
            }
        };
        let (client, kept) = (Arc::clone(&self.client), Arc::clone(&self.tracks));
        if let Some((hits, young)) = self.tracks.held(&key) {
            if !young && self.tracks.may_renew(&key) {
                tokio::spawn(ask(client, kept, Urgency::Background));
            }
            return Ok(hits);
        }
        ask(client, kept, Urgency::Search).await.map_err(mb_err)
    }

    /// The reading of an artist. It runs on its own: it is finished and kept also when whoever asked
    /// gave up, and nobody starts a second one beside it.
    fn read(&self, id: &str, urgency: Urgency) -> watch::Receiver<Reading> {
        let mut reading = self.reading.lock().unwrap_or_else(|e| e.into_inner());
        // A reading that broke off has nobody left who tells: it is started anew.
        if let Some((r, rank)) = reading.get(id).filter(|r| r.0.has_changed().is_ok()) {
            self.client.raise(rank, urgency);
            return r.clone();
        }
        let (tell, answer) = watch::channel(Reading::default());
        let rank = Rank::from(urgency);
        reading.insert(id.to_owned(), (answer.clone(), rank.clone()));
        let (client, artists) = (Arc::clone(&self.client), Arc::clone(&self.artists));
        let (all, id) = (Arc::clone(&self.reading), id.to_owned());
        tokio::spawn(async move {
            let r = client
                .read_artist(&id, &rank, |d| tell.send_modify(|r| r.so_far = Some(d)))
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
                    // It asks for a breath only, and somebody may stand before the page.
                    let short = named > Duration::ZERO && named.as_secs() <= RETRY_WAIT_MAX;
                    let rest = if short {
                        A_BREATH
                    } else {
                        named.max(ARTIST_COOL)
                    };
                    artists.leave_alone(&id, rest);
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
        let mut answer = self.read(&id, Urgency::Pictures);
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

    /// Reads the albums of an artist when there are none or old ones, while nobody else needs the line.
    /// `false`: there was nothing to do.
    pub async fn warm(&self, artist: &str) -> engine_domain::Result<bool> {
        let id = artist.to_ascii_lowercase();
        let good =
            |k: KeptArtist| k.whole() && unix_now().checked_sub(k.at).is_some_and(|a| a < WARM_TTL);
        if !is_uuid(&id)
            || self.artists.get(&id).await.is_some_and(good)
            || self.artists.cooling(&id).is_some()
        {
            return Ok(false);
        }
        let mut answer = self.read(&id, Urgency::Background);
        let end = match answer.wait_for(|r| r.end.is_some()).await {
            Ok(r) => r.end.clone(),
            Err(_) => None,
        };
        end.unwrap_or(Err(MbError::Network)).map_err(mb_err)?;
        Ok(true)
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
        // With something to show nobody waits for the rest of it.
        let urgency = match &kept {
            None => Urgency::Page,
            Some(k) if k.whole() => Urgency::Background,
            Some(_) => Urgency::Search,
        };
        let mut answer = self.read(&id, urgency);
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
    fn search_so_far(&self, text: &str) -> CatalogAnswer<'_, SearchSoFar> {
        let text = text.to_owned();
        let enough = |l: &Look| l.any() || l.over();
        Box::pin(async move { self.search_until(&text, enough).await })
    }
    fn search_kept(&self, text: &str) -> Option<SearchSoFar> {
        let (key, _) = typed(text).ok()?;
        if let Some((found, _)) = self.kept_search(&key) {
            return Some(SearchSoFar {
                found,
                whole: true,
                reading: false,
            });
        }
        let looking = self.looking.lock().unwrap_or_else(|e| e.into_inner());
        let now = looking.get(&key)?.0.borrow().clone();
        now.now().ok()
    }
    fn search_tracks(&self, text: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        let text = text.to_owned();
        Box::pin(async move { self.search_tracks_text(&text).await })
    }
    fn album_detail(&self, release_group: &str) -> CatalogAnswer<'_, Option<MusicAlbumDetail>> {
        let id = release_group.to_ascii_lowercase();
        Box::pin(async move {
            if !is_uuid(&id) {
                return Ok(None);
            }
            let ask = |client: Arc<MusicBrainzClient<T>>, kept: Arc<Stock<_>>| {
                let id = id.clone();
                async move {
                    let d = client.album_detail(&id).await?;
                    if let Some(d) = &d {
                        kept.put(&id, d).await;
                    }
                    Ok::<_, MbError>(d)
                }
            };
            let (client, albums) = (Arc::clone(&self.client), Arc::clone(&self.albums));
            if let Some((d, young)) = self.albums.get(&id).await {
                if !young && self.albums.may_renew(&id) {
                    tokio::spawn(ask(client, albums));
                }
                return Ok(Some(d));
            }
            ask(client, albums).await.map_err(mb_err)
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
    fn song_places(&self, recording: &str) -> CatalogAnswer<'_, Vec<SongPlace>> {
        let id = recording.to_owned();
        Box::pin(async move { self.client.song_places(&id).await.map_err(mb_err) })
    }
    fn same_song_places(
        &self,
        r: &str,
        title: &str,
        artist: &str,
    ) -> CatalogAnswer<'_, Vec<SongPlace>> {
        let (id, title, artist) = (r.to_owned(), title.to_owned(), artist.to_owned());
        Box::pin(async move {
            let found = self.client.same_song_places(&id, &title, &artist).await;
            found.map_err(mb_err)
        })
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
            confidence: Some(match provider {
                Provider::MusicBrainzArtist => ARTIST_LOOKUP_CONFIDENCE,
                _ => LOOKUP_CONFIDENCE,
            }),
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

    /// The looked-up id of an artist from before namesakes were told apart: it may be that of
    /// another one. `None` inside: no id yet. `None`: the id they have is right.
    fn doubted(&self, row: &ItemRow) -> Option<Option<String>> {
        if !Self::has(row, Provider::MusicBrainzArtist) {
            return Some(None);
        }
        let refs = self.env.refs.list(row.id).ok()?;
        let r = refs
            .into_iter()
            .find(|r| r.provider == Provider::MusicBrainzArtist)?;
        r.confidence
            .is_some_and(|c| c < ARTIST_LOOKUP_CONFIDENCE)
            .then_some(Some(r.external_id))
    }

    /// Nobody can say who the artist is: an id that was only a guess goes.
    fn stays_unknown(&self, row: &ItemRow, guessed: Option<&String>) {
        if guessed.is_some()
            && let Err(e) = (self.env.items).settle_artist(row.id, &ArtistFix::default())
        {
            tracing::warn!(error = %e, "guessed MusicBrainz id not removed");
        }
    }

    async fn artist(&self, row: &ItemRow, pass: &mut MbPass) -> std::result::Result<(), MbError> {
        let Some(guessed) = self.doubted(row) else {
            return Ok(());
        };
        let name = cache_key("artist", &norm(&row.title));
        let called = match self.cached(&name) {
            Some(None) => Called::Nobody,
            Some(Some(v)) => match (v["id"].as_str(), v["several"].as_array()) {
                (Some(id), _) => {
                    pass.from_cache += 1;
                    Called::One(id.to_owned())
                }
                (_, ids) => {
                    let ids = ids.into_iter().flatten();
                    Called::Several(ids.filter_map(|i| Some(i.as_str()?.to_owned())).collect())
                }
            },
            None => {
                pass.requests += 1;
                let called = self.client.called(&row.title).await?;
                self.unpause();
                let answer = match &called {
                    Called::Nobody => self.miss(),
                    Called::One(id) => {
                        pass.found += 1;
                        serde_json::json!({ "id": id })
                    }
                    Called::Several(ids) => serde_json::json!({ "several": ids }),
                };
                self.remember(&name, answer);
                called
            }
        };
        let id = match called {
            Called::Nobody => None,
            // The library keeps two apart who are written so ("NOVA", "Nova"). That MusicBrainz knows
            // one of them does not say which: the albums do.
            Called::One(id) if self.has_namesakes(row) => self.one_of(row, &[id], pass).await?,
            Called::One(id) => Some(id),
            Called::Several(ids) => self.one_of(row, &ids, pass).await?,
        };
        match id {
            Some(id) => self.set_ref(row.id, Provider::MusicBrainzArtist, &id),
            None => self.stays_unknown(row, guessed.as_ref()),
        }
        Ok(())
    }

    /// Whether the library has another artist of that name.
    fn has_namesakes(&self, row: &ItemRow) -> bool {
        let key = row.logical_key.trim_start_matches("artist:");
        let key = format!("artist:{}", artist_part(key).0);
        let all = self.env.items.namesakes(row.library_id, &key);
        all.is_ok_and(|all| (all.songs.iter()).any(|s| all.artists[s.artist].id != row.id))
    }

    /// Who of several by one name this artist is. Asked again when the library holds more of them.
    async fn one_of(
        &self,
        row: &ItemRow,
        ids: &[String],
        pass: &mut MbPass,
    ) -> std::result::Result<Option<String>, MbError> {
        let Ok(held) = Held::of(&*self.env.items, row.id, &row.title) else {
            return Ok(None);
        };
        let key = cache_key("artist", &format!("{}\n{}", row.id, held.key()));
        if let Some(known) = self.cached(&key) {
            return Ok(known.and_then(|v| Some(v["id"].as_str()?.to_owned())));
        }
        let found = self
            .client
            .made_by(&row.title, ids, &held, &mut pass.requests)
            .await?;
        self.unpause();
        match &found.who {
            Some(id) => {
                self.remember(&key, serde_json::json!({ "id": id }));
                pass.found += 1;
            }
            None => self.remember(&key, self.miss()),
        }
        if !found.parted.is_empty() {
            pass.found += 1;
            if let Err(e) = self.env.items.albums_are_by(found.parted) {
                tracing::warn!(error = %e, "whose the albums are was not stored");
            }
        }
        Ok(found.who)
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
        let artist_id = artist
            .provider_ids
            .iter()
            .find(|(p, _)| *p == Provider::MusicBrainzArtist)
            .map(|(_, v)| v.as_str());
        let key = cache_key(
            "album",
            &format!(
                "{}\n{}\n{}{}",
                norm(&artist.title),
                norm(&row.title),
                hint.as_deref().unwrap_or(""),
                artist_id.map(|i| format!("\n{i}")).unwrap_or_default()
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
            .find_album(&artist.title, artist_id, &row.title, hint.as_deref())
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
