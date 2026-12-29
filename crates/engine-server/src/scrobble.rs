//! Scrobbling wiring: the track lookup over the store and the service build.

use std::sync::Arc;

use engine_domain::{Id, ItemKind, ItemRepo, Provider, ScrobbleRepo, SettingRepo};
use engine_requests::crypto::Seal;
use engine_scrobble::{ScrobbleConfig, Scrobbler, TrackLookup, TrackMeta};

use crate::VERSION;

struct StoreTracks(engine_db::Store);

impl TrackLookup for StoreTracks {
    fn track(&self, item: Id) -> Option<TrackMeta> {
        let t = ItemRepo::by_id(&self.0, item).ok()??;
        if t.kind != ItemKind::Track {
            return None;
        }
        let album = t
            .parent_id
            .and_then(|p| ItemRepo::by_id(&self.0, p).ok().flatten());
        let artist = album
            .as_ref()
            .and_then(|a| a.parent_id)
            .and_then(|p| ItemRepo::by_id(&self.0, p).ok().flatten());
        let pid = |row: &engine_domain::ItemRow, p: Provider| {
            row.provider_ids
                .iter()
                .find(|(k, _)| *k == p)
                .map(|(_, v)| v.clone())
        };
        // The track's own artist tag first (a compilation, a guest), the album artist else.
        let tag_artist = t
            .files
            .iter()
            .find(|f| f.kind == engine_domain::FileKind::Audio && f.missing_since.is_none())
            .and_then(|f| {
                engine_domain::FileRepo::media_info(&self.0, f.id)
                    .ok()
                    .flatten()
            })
            .and_then(|i| i.tags)
            .and_then(|tags| tags.artist)
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty());
        let artist_name = tag_artist
            .or_else(|| artist.as_ref().map(|a| a.title.clone()))
            .filter(|a| !a.is_empty())?;
        if t.title.is_empty() {
            return None;
        }
        Some(TrackMeta {
            artist: artist_name,
            title: t.title.clone(),
            album: album.as_ref().map(|a| a.title.clone()),
            track_no: t
                .numbers
                .as_ref()
                .and_then(|n| n.episode)
                .filter(|n| *n > 0),
            duration_ms: t.runtime_ms,
            mbid_track: pid(&t, Provider::MusicBrainzTrack),
            mbid_artist: pid(&t, Provider::MusicBrainzArtist),
            mbid_release: album
                .as_ref()
                .and_then(|a| pid(a, Provider::MusicBrainzAlbum)),
        })
    }
}

pub fn build(
    store: &engine_db::Store,
    master: &[u8],
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Scrobbler {
    Scrobbler::new(ScrobbleConfig {
        repo: Arc::new(store.clone()) as Arc<dyn ScrobbleRepo>,
        settings: Arc::new(store.clone()) as Arc<dyn SettingRepo>,
        lookup: Arc::new(StoreTracks(store.clone())),
        seal: Seal::new(master),
        clock,
        version: VERSION.to_owned(),
    })
}
