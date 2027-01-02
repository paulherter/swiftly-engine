//! Search and detail answers of the music request area with the flags the page needs: is the hit
//! already in the library (matched by MusicBrainz id, never by name) and does the caller see a
//! request for it. Pure views over the catalog's answers; the catalog itself knows no library.

use std::collections::HashMap;

use engine_domain::music_requests::{
    AlbumTrackLine, MusicAlbumDetail, MusicAlbumHit, MusicArtistHit, MusicRequestFilter,
    MusicRequestKind, MusicSearchResult, MusicTrackHit,
};
use engine_domain::outside_match::closeness;
use engine_domain::requests::RequestState;
use serde::Serialize;

use super::MusicRequests;
use super::shelf::Shelf;
use crate::Actor;

/// The request that stands for a hit, whoever made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestRef {
    /// Only for the owner and for who may see all requests: nobody else learns that id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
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
    /// One of the sources has not answered yet; only for who asks with `parts=true`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// When to ask again for the rest.
    #[serde(rename = "retryAfterSecs", skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

impl FlaggedSearch {
    /// Of equally close hits the ones in the library come first.
    #[must_use]
    pub fn library_first(mut self, q: &str) -> Self {
        fn sort<T>(q: &str, all: &mut [Flagged<T>], name: impl Fn(&T) -> (&str, Option<&str>)) {
            all.sort_by_cached_key(|f| {
                let (title, by) = name(&f.hit);
                let near = closeness(q, title, by.as_slice());
                (std::cmp::Reverse(near), !f.in_library)
            });
        }
        sort(q, &mut self.artists, |a| (&a.name, None));
        sort(q, &mut self.albums, |a| (&a.title, a.artist.as_deref()));
        if let Some(t) = &mut self.tracks {
            sort(q, t, |t| (&t.title, t.artist.as_deref()));
        }
        self
    }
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
    /// One of its songs can be asked for alone.
    pub single_songs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistPage {
    pub artist: Flagged<MusicArtistHit>,
    pub albums: Vec<Flagged<MusicAlbumHit>>,
    /// Only the best known albums: the source that knows all of them did not answer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// When to ask again for the rest of them, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

/// What was asked for, by anybody, and still counts (not declined, not failed).
pub(super) struct Seen {
    by_id: HashMap<(MusicRequestKind, String), (RequestRef, String)>,
    /// Songs by title and artist: one song has many recordings, and a chart rarely names the one that was asked for.
    songs: HashMap<(String, String), RequestRef>,
}

/// Title and artist of a song as they are compared: "Song (Live)" is another one than "Song".
fn song_name(title: &str, artist: Option<&str>) -> Option<(String, String)> {
    let plain = |t: &str| -> String {
        let t = t.to_lowercase();
        t.chars().filter(|c| c.is_alphanumeric()).collect()
    };
    let (title, artist) = (plain(title), plain(artist?));
    (!title.is_empty() && !artist.is_empty()).then_some((title, artist))
}

impl Seen {
    pub(super) fn of(&self, kind: MusicRequestKind, mbid: &str) -> Option<RequestRef> {
        self.titled(kind, mbid).map(|(r, _)| r)
    }
    /// The same with the title of what was asked for.
    pub(super) fn titled(
        &self,
        kind: MusicRequestKind,
        mbid: &str,
    ) -> Option<(RequestRef, String)> {
        let key = (kind, mbid.to_ascii_lowercase());
        self.by_id.get(&key).cloned()
    }
    /// The song by its recording, or else by its name.
    pub(super) fn song(&self, mbid: &str, title: &str, artist: Option<&str>) -> Option<RequestRef> {
        self.of(MusicRequestKind::Track, mbid)
            .or_else(|| self.songs.get(&song_name(title, artist)?).cloned())
    }
}

/// How many of the newest requests are looked at for the flags, and how many one read brings.
const SEEN_MAX: u32 = 1000;
const SEEN_PAGE: u32 = 200;

impl MusicRequests {
    pub(super) fn seen(&self, a: &Actor) -> Seen {
        let all = self.rights_unchecked(a).is_ok_and(|r| r.view_all());
        let mut m = HashMap::new();
        let mut songs = HashMap::new();
        // Newest first: the first one per key wins.
        for offset in (0..SEEN_MAX).step_by(SEEN_PAGE as usize) {
            let list = self
                .c
                .repo
                .list(&MusicRequestFilter {
                    limit: SEEN_PAGE,
                    offset,
                    ..Default::default()
                })
                .unwrap_or_default();
            let last = list.len() < SEEN_PAGE as usize;
            for r in list {
                if matches!(r.state, RequestState::Declined | RequestState::Failed) {
                    continue;
                }
                let one = RequestRef {
                    id: (all || r.user_id == a.id).then(|| r.id.to_string()),
                    state: r.state.as_str(),
                };
                if r.kind == MusicRequestKind::Track
                    && let Some(name) = song_name(&r.title, r.artist.as_deref())
                {
                    songs.entry(name).or_insert_with(|| one.clone());
                }
                m.entry((r.kind, r.mbid)).or_insert((one, r.title));
            }
            if last {
                break;
            }
        }
        Seen { by_id: m, songs }
    }

    fn have_artist(&self, mbid: &str) -> bool {
        self.avail
            .as_ref()
            .is_some_and(|v| v.artist_in_library(mbid).unwrap_or(false))
    }
    /// All of it: an album of which only some songs are there can still be asked for.
    pub(super) fn have_album(&self, mbid: &str) -> bool {
        self.shelf_now(mbid) == Shelf::Whole
    }
    pub(crate) fn have_track(&self, mbid: &str) -> bool {
        self.avail
            .as_ref()
            .is_some_and(|v| v.track_in_library(mbid).unwrap_or(false))
    }

    fn flag_artist(&self, s: &Seen, h: MusicArtistHit) -> Flagged<MusicArtistHit> {
        let here = self.have_artist(&h.mbid);
        let request = s.of(MusicRequestKind::Artist, &h.mbid);
        Flagged {
            in_library: here,
            requested: self.unless_over(request, !here),
            library_album_id: None,
            library_artist_id: None,
            hit: h,
        }
    }
    /// A request that ended says nothing about what is not here, or not whole (any more).
    pub(super) fn unless_over(&self, q: Option<RequestRef>, open: bool) -> Option<RequestRef> {
        let over = open && self.avail.is_some();
        q.filter(|q| !over || q.state != RequestState::Available.as_str())
    }
    /// An album tile of a page: also carries the library item id.
    fn flag_album_linked(&self, s: &Seen, h: MusicAlbumHit) -> Flagged<MusicAlbumHit> {
        let mut f = self.flag_album(s, h);
        f.library_album_id = self
            .avail
            .as_ref()
            .and_then(|v| v.album_item(&f.hit.mbid).ok().flatten())
            .or_else(|| self.single_item(&f.hit.mbid))
            .map(|i| i.to_string());
        f
    }
    fn flag_album(&self, s: &Seen, h: MusicAlbumHit) -> Flagged<MusicAlbumHit> {
        let whole = self.have_album(&h.mbid);
        let request = s.of(MusicRequestKind::Album, &h.mbid);
        Flagged {
            in_library: whole,
            requested: self.unless_over(request, !whole),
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
            partial: false,
            retry_after_secs: None,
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
        let by = album.hit.artist.clone();
        AlbumPage {
            in_library: album.in_library,
            lossless,
            request: album.requested.clone(),
            single_songs: self.slskd_is_live() || self.lidarr_songs(),
            tracks: d
                .tracks
                .into_iter()
                .map(|t| Flagged {
                    in_library: t.mbid.as_deref().is_some_and(|m| self.have_track(m)),
                    requested: t
                        .mbid
                        .as_deref()
                        .and_then(|m| s.song(m, &t.title, by.as_deref())),
                    library_album_id: None,
                    library_artist_id: None,
                    hit: t,
                })
                .collect(),
            album,
        }
    }

    pub fn flag_artist_page(&self, a: &Actor, now: super::ArtistNow) -> ArtistPage {
        let d = now.detail;
        let s = self.seen(a);
        let mut artist = self.flag_artist(&s, d.artist);
        if artist.in_library {
            artist.library_artist_id = self
                .avail
                .as_ref()
                .and_then(|v| v.artist_item(&artist.hit.mbid).ok().flatten())
                .map(|i| i.to_string());
        }
        let albums: Vec<_> = d
            .albums
            .into_iter()
            .map(|h| self.flag_album_linked(&s, h))
            .collect();
        // Albums are open again: the whole artist can be asked for once more.
        let open = albums.iter().any(|a| !a.in_library);
        artist.requested = self.unless_over(artist.requested, open);
        ArtistPage {
            partial: now.partial,
            retry_after_secs: now.again.map(|d| d.as_secs()),
            artist,
            albums,
        }
    }
}
