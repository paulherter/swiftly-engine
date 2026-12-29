//! Search and detail answers of the music request area with the flags the page needs: is the hit
//! already in the library (matched by MusicBrainz id, never by name) and does the caller see a
//! request for it. Pure views over the catalog's answers; the catalog itself knows no library.

use std::collections::HashMap;

use engine_domain::music_requests::{
    AlbumTrackLine, MusicAlbumDetail, MusicAlbumHit, MusicArtistDetail, MusicArtistHit,
    MusicRequestFilter, MusicRequestKind, MusicSearchResult, MusicTrackHit,
};
use engine_domain::requests::RequestState;
use serde::Serialize;

use super::MusicRequests;
use super::shelf::Shelf;
use crate::Actor;

/// The request the caller can see for a hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestRef {
    pub id: String,
    pub state: &'static str,
}

/// A catalog hit plus its flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Flagged<T> {
    #[serde(flatten)]
    pub hit: T,
    pub in_library: bool,
    pub requested: Option<RequestRef>,
    /// Pages only: the library album item, also when only some of its songs are there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_album_id: Option<String>,
    /// Artist page only: the library artist item when the artist is in the library.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_artist_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlaggedSearch {
    pub artists: Vec<Flagged<MusicArtistHit>>,
    pub albums: Vec<Flagged<MusicAlbumHit>>,
    /// Only when the caller asked for tracks (`kinds=...track`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<Flagged<MusicTrackHit>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumPage {
    pub album: Flagged<MusicAlbumHit>,
    pub tracks: Vec<Flagged<AlbumTrackLine>>,
    pub in_library: bool,
    /// `Some` only while the album is in the library: every file is lossless.
    pub lossless: Option<bool>,
    pub request: Option<RequestRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistPage {
    pub artist: Flagged<MusicArtistHit>,
    pub albums: Vec<Flagged<MusicAlbumHit>>,
}

/// Requests the caller sees, newest first, that still count (not declined, not failed).
struct Seen(HashMap<(MusicRequestKind, String), RequestRef>);

impl Seen {
    fn of(&self, kind: MusicRequestKind, mbid: &str) -> Option<RequestRef> {
        self.0.get(&(kind, mbid.to_ascii_lowercase())).cloned()
    }
}

/// How many of the caller's newest requests are looked at for the flags.
const SEEN_MAX: u32 = 500;

impl MusicRequests {
    fn seen(&self, a: &Actor) -> Seen {
        let list = self
            .list(
                a,
                MusicRequestFilter {
                    limit: SEEN_MAX,
                    ..Default::default()
                },
            )
            .unwrap_or_default();
        let mut m = HashMap::new();
        // Newest first: the first one per key wins.
        for r in list {
            if matches!(r.state, RequestState::Declined | RequestState::Failed) {
                continue;
            }
            m.entry((r.kind, r.mbid.clone())).or_insert(RequestRef {
                id: r.id.to_string(),
                state: r.state.as_str(),
            });
        }
        Seen(m)
    }

    fn have_artist(&self, mbid: &str) -> bool {
        self.avail
            .as_ref()
            .is_some_and(|v| v.artist_in_library(mbid).unwrap_or(false))
    }
    /// All of it: an album of which only some songs are there can still be asked for.
    fn have_album(&self, mbid: &str) -> bool {
        self.shelf_now(mbid) == Shelf::Whole
    }
    fn have_track(&self, mbid: &str) -> bool {
        self.avail
            .as_ref()
            .is_some_and(|v| v.track_in_library(mbid).unwrap_or(false))
    }

    fn flag_artist(&self, s: &Seen, h: MusicArtistHit) -> Flagged<MusicArtistHit> {
        Flagged {
            in_library: self.have_artist(&h.mbid),
            requested: s.of(MusicRequestKind::Artist, &h.mbid),
            library_album_id: None,
            library_artist_id: None,
            hit: h,
        }
    }
    /// An album tile of a page: also carries the library item id.
    fn flag_album_linked(&self, s: &Seen, h: MusicAlbumHit) -> Flagged<MusicAlbumHit> {
        let mut f = self.flag_album(s, h);
        f.library_album_id = self
            .avail
            .as_ref()
            .and_then(|v| v.album_item(&f.hit.mbid).ok().flatten())
            .map(|i| i.to_string());
        f
    }
    fn flag_album(&self, s: &Seen, h: MusicAlbumHit) -> Flagged<MusicAlbumHit> {
        let whole = self.have_album(&h.mbid);
        // A request that ended says nothing about an album that is not whole (any more).
        let over = self.avail.is_some() && !whole;
        let request = s.of(MusicRequestKind::Album, &h.mbid);
        Flagged {
            in_library: whole,
            requested: request.filter(|q| !over || q.state != RequestState::Available.as_str()),
            library_album_id: None,
            library_artist_id: None,
            hit: h,
        }
    }

    /// The search answer with `inLibrary` and `requested` on every hit. `tracks` is `Some` when
    /// the caller asked for recordings.
    pub fn flag_search(
        &self,
        a: &Actor,
        found: MusicSearchResult,
        tracks: Option<Vec<MusicTrackHit>>,
    ) -> FlaggedSearch {
        let s = self.seen(a);
        FlaggedSearch {
            artists: found
                .artists
                .into_iter()
                .map(|h| self.flag_artist(&s, h))
                .collect(),
            albums: found
                .albums
                .into_iter()
                .map(|h| self.flag_album(&s, h))
                .collect(),
            tracks: tracks.map(|t| {
                t.into_iter()
                    .map(|h| Flagged {
                        in_library: self.have_track(&h.mbid),
                        requested: s.of(MusicRequestKind::Track, &h.mbid),
                        library_album_id: None,
                        library_artist_id: None,
                        hit: h,
                    })
                    .collect()
            }),
        }
    }

    pub fn flag_album_page(&self, a: &Actor, d: MusicAlbumDetail) -> AlbumPage {
        let s = self.seen(a);
        // The page lists the usual edition: from now on every list knows how much there is to have.
        if !d.tracks.is_empty() {
            self.note_size(&d.album.mbid, u32::try_from(d.tracks.len()).unwrap_or(0));
        }
        let album = self.flag_album_linked(&s, d.album);
        let lossless = album.in_library.then(|| {
            let files = self
                .avail
                .as_ref()
                .and_then(|v| v.album_files(&album.hit.mbid).ok())
                .unwrap_or_default();
            !files.is_empty() && files.iter().all(|f| super::slskd::lossless(f))
        });
        AlbumPage {
            in_library: album.in_library,
            lossless,
            request: album.requested.clone(),
            tracks: d
                .tracks
                .into_iter()
                .map(|t| Flagged {
                    in_library: t.mbid.as_deref().is_some_and(|m| self.have_track(m)),
                    requested: t
                        .mbid
                        .as_deref()
                        .and_then(|m| s.of(MusicRequestKind::Track, m)),
                    library_album_id: None,
                    library_artist_id: None,
                    hit: t,
                })
                .collect(),
            album,
        }
    }

    pub fn flag_artist_page(&self, a: &Actor, d: MusicArtistDetail) -> ArtistPage {
        let s = self.seen(a);
        let mut artist = self.flag_artist(&s, d.artist);
        if artist.in_library {
            artist.library_artist_id = self
                .avail
                .as_ref()
                .and_then(|v| v.artist_item(&artist.hit.mbid).ok().flatten())
                .map(|i| i.to_string());
        }
        ArtistPage {
            artist,
            albums: d
                .albums
                .into_iter()
                .map(|h| self.flag_album_linked(&s, h))
                .collect(),
        }
    }
}
