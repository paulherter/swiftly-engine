//! The most listened-to artists worldwide for the "Beliebte Künstler" row. Source: ListenBrainz
//! sitewide statistics (public, no key). Rules kept here: one fixed host over https, a User-Agent
//! that names the program and its version, a short timeout, a capped answer. The answer is cached
//! for a day (a week as a stale fallback) and a failed ask is not repeated for a while, so a page
//! visit never waits on a broken service and never shows an error.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine_domain::music_requests::{MusicTopArtist, TopArtistCatalog, TopArtistsFut};
use engine_domain::{EngineError, Result};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::musicbrainz::is_uuid;

/// The one host this module talks to.
pub const LB_HOST: &str = "api.listenbrainz.org";
const USER_AGENT: &str = concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION"));
const MAX_BYTES: usize = 1024 * 1024;
/// How many artists are asked for (some come without an id and are dropped).
const ASK: u32 = 40;
/// How many artists the row keeps.
pub const TOP_KEEP: usize = 30;
const TTL: Duration = Duration::from_secs(24 * 3600);
const STALE_MAX: Duration = Duration::from_secs(7 * 24 * 3600);
/// After a failed ask nothing goes out for this long.
const RETRY_AFTER_FAIL: Duration = Duration::from_secs(15 * 60);

struct Entry {
    at: Instant,
    items: Vec<MusicTopArtist>,
}

pub struct TopArtists<T> {
    transport: T,
    cache: Mutex<Option<Entry>>,
    /// One question at a time.
    flight: tokio::sync::Mutex<()>,
    failed_at: Mutex<Option<Instant>>,
}

/// Reads the answer of `/1/stats/sitewide/artists`. Artists without a valid MusicBrainz id are
/// dropped (no id, no request); duplicates are dropped; the order of the answer is kept.
pub fn parse_top_artists(body: &[u8]) -> Option<Vec<MusicTopArtist>> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let list = v["payload"]["artists"].as_array()?;
    let mut out: Vec<MusicTopArtist> = Vec::new();
    for a in list {
        let id = a["artist_mbid"]
            .as_str()
            .or_else(|| a["artist_mbids"].as_array()?.first()?.as_str())
            .filter(|i| is_uuid(i))
            .map(str::to_ascii_lowercase);
        let name = a["artist_name"].as_str().map(str::trim).filter(|n| {
            !n.is_empty() && n.chars().count() <= 200 && !n.chars().any(char::is_control)
        });
        let (Some(mbid), Some(name)) = (id, name) else {
            continue;
        };
        if out.iter().any(|x| x.mbid == mbid) {
            continue;
        }
        out.push(MusicTopArtist {
            mbid,
            name: name.to_owned(),
            listen_count: a["listen_count"].as_u64().unwrap_or(0),
        });
        if out.len() >= TOP_KEEP {
            break;
        }
    }
    Some(out)
}

impl<T: HttpTransport> TopArtists<T> {
    pub fn new(transport: T) -> Self {
        TopArtists {
            transport,
            cache: Mutex::new(None),
            flight: tokio::sync::Mutex::new(()),
            failed_at: Mutex::new(None),
        }
    }

    fn cached(&self, limit: Duration) -> Option<Vec<MusicTopArtist>> {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.as_ref()
            .filter(|e| e.at.elapsed() < limit)
            .map(|e| e.items.clone())
    }

    async fn fetch(&self) -> Option<Vec<MusicTopArtist>> {
        let mut url = Url::parse(&format!("https://{LB_HOST}/1/stats/sitewide/artists")).ok()?;
        url.query_pairs_mut()
            .append_pair("range", "month")
            .append_pair("count", &ASK.to_string());
        let mut req = HttpRequest::new(Method::Get, url);
        req.set_header("User-Agent", USER_AGENT);
        req.set_header("Accept", "application/json");
        req.timeout = Some(Duration::from_secs(15));
        let resp = self.transport.send(req).await.ok()?;
        if resp
            .url
            .as_ref()
            .is_some_and(|u| u.host_str() != Some(LB_HOST) || u.scheme() != "https")
        {
            return None;
        }
        // 204 means "no statistics yet": an empty row, not an error.
        if resp.status == 204 {
            return Some(Vec::new());
        }
        if !(200..300).contains(&resp.status) || resp.body.len() > MAX_BYTES {
            return None;
        }
        parse_top_artists(&resp.body)
    }

    pub async fn top_artists(&self) -> Result<Vec<MusicTopArtist>> {
        if let Some(hit) = self.cached(TTL) {
            return Ok(hit);
        }
        let _one_at_a_time = self.flight.lock().await;
        if let Some(hit) = self.cached(TTL) {
            return Ok(hit);
        }
        let cooling = self
            .failed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() < RETRY_AFTER_FAIL);
        let found = if cooling { None } else { self.fetch().await };
        match found {
            Some(items) => {
                *self.failed_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
                *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(Entry {
                    at: Instant::now(),
                    items: items.clone(),
                });
                Ok(items)
            }
            None => {
                if !cooling {
                    *self.failed_at.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                }
                self.cached(STALE_MAX).ok_or(EngineError::External {
                    provider: "listenbrainz".into(),
                })
            }
        }
    }
}

impl<T: HttpTransport + 'static> TopArtistCatalog for TopArtists<T> {
    fn top(&self) -> TopArtistsFut<'_> {
        Box::pin(async move { self.top_artists().await })
    }
}
