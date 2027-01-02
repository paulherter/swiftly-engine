//! Looks up the songs of an imported playlist at MusicBrainz. Nobody waits for them: they come last in the one line to it.

use std::time::Duration;

use engine_domain::EngineError;
use engine_domain::music_requests::{CatalogAnswer, MusicTrackHit};
use engine_domain::playlist_import::SongFinder;
use swiftly_net::HttpTransport;

use crate::mb_line::Urgency;
use crate::musicbrainz::{MbError, MusicBrainzClient, phrase};

const HITS: u32 = 25;

pub struct PlaylistSongs<T>(MusicBrainzClient<T>);

impl<T: HttpTransport> PlaylistSongs<T> {
    pub fn new(client: MusicBrainzClient<T>) -> Self {
        PlaylistSongs(client.at(Urgency::Background))
    }

    async fn ask(&self, query: String) -> engine_domain::Result<Vec<MusicTrackHit>> {
        match self.0.recordings(&query, HITS).await {
            Ok(l) => Ok(l),
            Err(MbError::NotFound) => Ok(Vec::new()),
            // These say nothing about the song: it is asked for again later.
            Err(MbError::RateLimited(after)) => Err(EngineError::Busy {
                retry_after: Duration::from_secs(after.unwrap_or(60)),
            }),
            Err(MbError::Network) => Err(EngineError::Busy {
                retry_after: Duration::from_secs(60),
            }),
            Err(_) => Err(EngineError::External {
                provider: "musicbrainz".into(),
            }),
        }
    }
}

impl<T: HttpTransport + 'static> SongFinder for PlaylistSongs<T> {
    fn by_isrc(&self, isrc: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        Box::pin(self.ask(format!("isrc:{}", phrase(isrc))))
    }
    fn by_name(&self, artist: &str, title: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        let words = format!("recording:{} AND artist:{}", phrase(title), phrase(artist));
        Box::pin(self.ask(words))
    }
}
