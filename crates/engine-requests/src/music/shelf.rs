//! How much of an album the library holds. One song does not make its album present; an album
//! somebody has in another edition, or without a lost song, is not loaded again by itself.

use std::sync::Arc;

use engine_domain::Result;
use engine_domain::music_requests::{AlbumHeld, MusicAlbumInfo, MusicAvailabilityRepo};

use super::MusicRequests;

/// Track counts kept in memory; more than any library page asks for.
const SIZES_MAX: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shelf {
    Nothing,
    /// Less than half: single songs.
    Songs,
    /// Half or more, but not all.
    Mostly,
    Whole,
    /// Something is there and MusicBrainz did not say how much there is to have. Ask again.
    Later,
}

/// `size`: the tracks of the usual edition, 0 when MusicBrainz knows none. Then the highest track
/// numbers of what is there have to do.
fn judge(held: AlbumHeld, size: u32) -> Shelf {
    let all = if size > 0 { size } else { held.at_least };
    if held.tracks == 0 {
        Shelf::Nothing
    } else if held.tracks >= all {
        Shelf::Whole
    } else if held.tracks >= all.div_ceil(2) {
        Shelf::Mostly
    } else {
        Shelf::Songs
    }
}

impl MusicRequests {
    fn album_info(&self) -> Option<Arc<dyn MusicAlbumInfo>> {
        let slskd = self.slskd.as_ref().map(|w| Arc::clone(&w.albums));
        slskd.or_else(|| self.usenet.as_ref().map(|w| Arc::clone(&w.albums)))
    }

    fn known_size(&self, mbid: &str) -> Option<u32> {
        let sizes = self.sizes.lock().unwrap_or_else(|e| e.into_inner());
        sizes.get(&mbid.to_ascii_lowercase()).copied()
    }

    /// Remembers how many tracks the usual edition of an album has (0: nobody knows).
    pub(super) fn note_size(&self, mbid: &str, tracks: u32) {
        let mut sizes = self.sizes.lock().unwrap_or_else(|e| e.into_inner());
        if sizes.len() >= SIZES_MAX {
            sizes.clear();
        }
        sizes.insert(mbid.to_ascii_lowercase(), tracks);
    }

    /// What the library holds of an album. MusicBrainz is asked once, and only when something is
    /// there.
    pub(super) async fn shelf(
        &self,
        avail: &dyn MusicAvailabilityRepo,
        mbid: &str,
    ) -> Result<Shelf> {
        // The song of a single may lie on its album.
        if self.single_is_here(mbid) {
            return Ok(Shelf::Whole);
        }
        let held = avail.album_held(mbid)?;
        if held.tracks == 0 {
            return Ok(Shelf::Nothing);
        }
        if let Some(n) = self.known_size(mbid) {
            return Ok(judge(held, n));
        }
        let Some(info) = self.album_info() else {
            return Ok(judge(held, 0));
        };
        let Ok(found) = info.tracks(mbid).await else {
            return Ok(Shelf::Later);
        };
        let size = found.map_or(0, |t| t.track_count);
        self.note_size(mbid, size);
        Ok(judge(held, size))
    }

    /// The same without asking anybody, for lists and pages.
    pub(super) fn shelf_now(&self, mbid: &str) -> Shelf {
        if self.single_is_here(mbid) {
            return Shelf::Whole;
        }
        let held = self.avail.as_ref().and_then(|v| v.album_held(mbid).ok());
        judge(
            held.unwrap_or_default(),
            self.known_size(mbid).unwrap_or_default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_is_no_album_and_a_missing_bonus_track_is_no_hole() {
        let held = |tracks, at_least| AlbumHeld { tracks, at_least };
        assert_eq!(judge(held(0, 0), 12), Shelf::Nothing);
        assert_eq!(judge(held(1, 1), 12), Shelf::Songs);
        assert_eq!(judge(held(5, 5), 12), Shelf::Songs);
        assert_eq!(judge(held(6, 6), 12), Shelf::Mostly);
        assert_eq!(judge(held(11, 12), 12), Shelf::Mostly);
        assert_eq!(judge(held(12, 12), 12), Shelf::Whole);
        assert_eq!(judge(held(14, 14), 12), Shelf::Whole);
        // A single has one track.
        assert_eq!(judge(held(1, 1), 1), Shelf::Whole);
        // MusicBrainz knows no track list: the numbers of the tracks tell.
        assert_eq!(judge(held(1, 6), 0), Shelf::Songs);
        assert_eq!(judge(held(10, 10), 0), Shelf::Whole);
        assert_eq!(judge(held(1, 0), 0), Shelf::Whole);
    }
}
