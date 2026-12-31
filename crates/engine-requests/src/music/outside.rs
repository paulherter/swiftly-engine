//! Looking up music that is not on this server. With a Lidarr connected its catalogue answers the
//! search: it is the one the request goes to, and it holds when MusicBrainz is overloaded.
//! MusicBrainz stands in for the search and comes first for the pages, because only it knows all
//! albums of an artist and the songs of an album.
//! A search does not wait for a slow Lidarr alone: after a moment MusicBrainz is asked as well, and
//! a Lidarr that is gone gets the pause it has for everything else.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_domain::music_requests::{
    MusicAlbumDetail, MusicArtistDetail, MusicCatalog, MusicSearchResult,
};
use engine_domain::{EngineError, Result};
use futures_util::future::{Either, select};
use tokio::sync::oneshot;

use super::MusicRequests;
use crate::arr::ArrError;
use crate::lidarr::LidarrApi;

/// So long one source may take before the other one is asked.
const PATIENCE: Duration = Duration::from_secs(8);
/// So long Lidarr has a search to itself before MusicBrainz is asked as well.
const HEAD_START: Duration = Duration::from_millis(1500);
/// So long a Lidarr that gave no answer may take to say that it is there at all.
const SIGN_OF_LIFE: Duration = Duration::from_secs(3);
/// The pause of a Lidarr that is gone (Unix ms), as after its first failed call elsewhere.
const PAUSE_MS: i64 = 30_000;
/// Typing the same word again asks nobody.
const KEEP: Duration = Duration::from_secs(10 * 60);
const KEEP_MAX: usize = 200;

/// What Lidarr found, by its address and the word.
pub(super) type Found = Arc<Mutex<HashMap<(String, String), (Instant, MusicSearchResult)>>>;

fn silent() -> EngineError {
    EngineError::External {
        provider: "musicbrainz".into(),
    }
}

fn any(r: &MusicSearchResult) -> bool {
    !r.artists.is_empty() || !r.albums.is_empty()
}

/// The answer of the catalogue; too late counts as none.
async fn soon<T>(f: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(PATIENCE, f)
        .await
        .unwrap_or_else(|_| Err(silent()))
}

impl MusicRequests {
    /// The connected Lidarr and its address, when it may be called now.
    fn lidarr_open(&self) -> Option<(String, Box<dyn LidarrApi>)> {
        let w = self.lidarr.as_ref()?;
        let (cfg, key) = self.live_config(w).ok()?;
        if Self::blocked(w, self.now()) {
            return None;
        }
        let api = w.connector.connect(&cfg.url, &key).ok()?;
        Some((cfg.url, api))
    }

    /// Artists and albums by free text.
    pub async fn search_outside(
        &self,
        cat: Option<&dyn MusicCatalog>,
        text: &str,
    ) -> Result<MusicSearchResult> {
        let q = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !(2..=100).contains(&q.chars().count()) {
            return Err(EngineError::invalid("q", "2 to 100 characters"));
        }
        let (mut nothing, mut late) = (None, None);
        if let Some((url, api)) = self.lidarr_open() {
            let key = (url, q.to_lowercase());
            let known = {
                let c = self.found.lock().unwrap_or_else(|e| e.into_inner());
                c.get(&key)
                    .filter(|(at, _)| at.elapsed() < KEEP)
                    .map(|(_, r)| r.clone())
            };
            if let Some(r) = known {
                return Ok(r);
            }
            let mut answer = self.ask_lidarr(api, key, q.clone());
            let in_time = if cat.is_some() {
                tokio::time::timeout(HEAD_START, &mut answer).await
            } else {
                Ok((&mut answer).await)
            };
            match in_time {
                Ok(Ok(Some(r))) if any(&r) => return Ok(r),
                Ok(r) => nothing = r.ok().flatten(),
                Err(_) => late = Some(answer),
            }
        }
        let Some(cat) = cat else {
            return nothing.ok_or_else(silent);
        };
        let brainz = cat.search(&q);
        // Whoever finds something first; what only one of them finds counts as well.
        let found = match late {
            None => brainz.await,
            Some(late) => match select(brainz, late).await {
                Either::Left((Ok(r), _)) if any(&r) => return Ok(r),
                Either::Left((r, late)) => {
                    nothing = late.await.ok().flatten();
                    r
                }
                Either::Right((Ok(Some(r)), _)) if any(&r) => return Ok(r),
                Either::Right((r, brainz)) => {
                    nothing = r.ok().flatten();
                    brainz.await
                }
            },
        };
        match (found, nothing) {
            (_, Some(r)) if any(&r) => Ok(r),
            (Err(_), Some(r)) => Ok(r),
            (r, _) => r,
        }
    }

    /// Asks Lidarr apart from the search that wants it: what it finds is kept, and that it is gone is
    /// noted, also when the answer comes too late or nobody waits any more.
    fn ask_lidarr(
        &self,
        api: Box<dyn LidarrApi>,
        key: (String, String),
        q: String,
    ) -> oneshot::Receiver<Option<MusicSearchResult>> {
        let (tell, answer) = oneshot::channel();
        let me = self.clone();
        tokio::spawn(async move {
            let url = key.0.clone();
            let (found, silent) = match tokio::time::timeout(PATIENCE, api.search(&q)).await {
                Ok(Ok(r)) => (Some(r), false),
                Ok(Err(e)) => {
                    tracing::info!(error = %e, "Lidarr did not answer a music search");
                    (None, matches!(e, ArrError::Network(_)))
                }
                Err(_) => {
                    tracing::info!("Lidarr took too long for a music search");
                    (None, true)
                }
            };
            if let Some(r) = found.as_ref().filter(|r| any(r)) {
                let mut c = me.found.lock().unwrap_or_else(|e| e.into_inner());
                if c.len() >= KEEP_MAX {
                    c.clear();
                }
                c.insert(key, (Instant::now(), r.clone()));
            }
            let _ = tell.send(found);
            // Only its catalogue may be slow: then it goes on with the requests.
            if silent
                && !matches!(
                    tokio::time::timeout(SIGN_OF_LIFE, api.status()).await,
                    Ok(Ok(_))
                )
            {
                me.pause_lidarr(&url);
            }
        });
        answer
    }

    /// The Lidarr at `url` is gone: nobody calls it for a while.
    fn pause_lidarr(&self, url: &str) {
        let Some(w) = self.lidarr.as_ref() else {
            return;
        };
        if self.live_config(w).is_ok_and(|(cfg, _)| cfg.url == url) {
            let until = self.now() + PAUSE_MS;
            let mut b = w.backoff.lock().unwrap_or_else(|e| e.into_inner());
            b.1 = b.1.max(until);
        }
    }

    /// An album with its songs; without them when only Lidarr answers. `None`: unknown.
    pub async fn album_outside(
        &self,
        cat: Option<&dyn MusicCatalog>,
        mbid: &str,
    ) -> Result<Option<MusicAlbumDetail>> {
        let first = match cat {
            Some(c) => soon(c.album_detail(mbid)).await,
            None => Err(silent()),
        };
        if matches!(first, Ok(Some(_))) {
            return first;
        }
        if let Some((_, api)) = self.lidarr_open()
            && let Ok(Ok(Some(album))) = tokio::time::timeout(PATIENCE, api.album_facts(mbid)).await
        {
            return Ok(Some(MusicAlbumDetail {
                album,
                tracks: Vec::new(),
            }));
        }
        first
    }

    /// An artist with the albums, and whether those are only some of them (Lidarr's best hits).
    pub async fn artist_outside(
        &self,
        cat: Option<&dyn MusicCatalog>,
        mbid: &str,
    ) -> Result<Option<(MusicArtistDetail, bool)>> {
        let first = match cat {
            Some(c) => soon(c.artist_detail(mbid)).await,
            None => Err(silent()),
        };
        if let Ok(Some(d)) = first {
            return Ok(Some((d, false)));
        }
        if let Some((_, api)) = self.lidarr_open()
            && let Ok(Ok(Some(d))) = tokio::time::timeout(PATIENCE, api.artist_facts(mbid)).await
        {
            return Ok(Some((d, true)));
        }
        first.map(|_| None)
    }
}
