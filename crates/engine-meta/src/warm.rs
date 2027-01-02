//! The artists of the library, read from outside before somebody opens them: their page is there at
//! once then. One artist after the other at the end of the line; what is kept and young is passed
//! over, so after a restart it goes on where it stopped.

use std::collections::VecDeque;
use std::sync::Mutex;

use engine_domain::{EngineError, ItemKind, ItemQuery, Provider, Result};
use swiftly_net::HttpTransport;

use crate::job::MetaEnv;
use crate::musicbrainz::MusicSearch;
use crate::songs::Songs;

/// The folders with the answers hold no more than that.
const MOST: u32 = 2000;
/// So often the library is looked through.
const LOOK_EVERY_MS: i64 = 3600 * 1000;

#[derive(Default)]
struct Round {
    queue: VecDeque<String>,
    looked_at: Option<i64>,
}

pub struct ArtistWarmer<T> {
    env: MetaEnv,
    albums: MusicSearch<T>,
    songs: Songs<T>,
    round: Mutex<Round>,
}

impl<T: HttpTransport + 'static> ArtistWarmer<T> {
    pub fn new(env: MetaEnv, albums: MusicSearch<T>, songs: Songs<T>) -> Self {
        ArtistWarmer {
            env,
            albums,
            songs,
            round: Mutex::default(),
        }
    }

    fn round(&self) -> std::sync::MutexGuard<'_, Round> {
        self.round.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reads up to `budget` artists that are not kept yet, as long as `allowed` says so. Returns how many.
    /// A source that is busy or away ends it, the artist comes up again at the next look.
    pub async fn run_pass(&self, budget: u32, allowed: &(dyn Fn() -> bool + Sync)) -> Result<u32> {
        self.look()?;
        let mut read = 0;
        while read < budget && allowed() {
            let Some(artist) = self.round().queue.pop_front() else {
                break;
            };
            let albums = self.albums.warm(&artist).await?;
            // ListenBrainz does not tell everybody about every artist: the next one may work.
            let songs = match self.songs.warm(&artist).await {
                Err(EngineError::External { .. }) => false,
                r => r?,
            };
            read += u32::from(albums || songs);
        }
        Ok(read)
    }

    fn look(&self) -> Result<()> {
        let now = (self.env.clock)();
        {
            let mut r = self.round();
            let lately = |at: i64| (0..LOOK_EVERY_MS).contains(&(now - at));
            if !r.queue.is_empty() || r.looked_at.is_some_and(lately) {
                return Ok(());
            }
            r.looked_at = Some(now);
        }
        let (mut queue, mut start) = (VecDeque::new(), 0);
        while start < MOST {
            let page = self.env.items.query(&ItemQuery {
                kinds: vec![ItemKind::Artist],
                hide_missing: true,
                start,
                limit: 200,
                ..ItemQuery::default()
            })?;
            let n = page.items.len() as u32;
            queue.extend(page.items.into_iter().filter_map(|row| {
                let mut ids = row.provider_ids.into_iter();
                Some(ids.find(|(p, _)| *p == Provider::MusicBrainzArtist)?.1)
            }));
            if n < 200 {
                break;
            }
            start += n;
        }
        self.round().queue = queue;
        Ok(())
    }
}
