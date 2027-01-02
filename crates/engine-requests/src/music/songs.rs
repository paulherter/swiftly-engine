//! Songs of the outside catalogues with what a button may ask for. Only slskd brings one song. Lidarr
//! and Usenet know releases, so there the button asks for the single, or else for the EP or album
//! the song is on, and says which.

use engine_domain::music_requests::{MusicRequestKind, OutSong};
use engine_domain::requests::RequestState;
use serde::Serialize;

use super::MusicRequests;
use super::flags::RequestRef;
use crate::Actor;

/// What the button of a song asks for, ready for `POST /music/requests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongAsk {
    pub kind: MusicRequestKind,
    pub mbid: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    /// Albums only: `Single`, `EP` or `Album`.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub primary_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
}

/// Another release with the song on it that was asked for already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Coming {
    pub title: String,
    pub state: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongFlags {
    /// `None`: nobody here can bring it, or nobody has looked up yet which release it is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<SongAsk>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested: Option<RequestRef>,
    /// The song comes anyway: asking for `ask` as well would bring it twice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coming: Option<Coming>,
    /// The release is in the library, whole, while the song was not found by its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_album_id: Option<String>,
    /// A file with this recording id is there.
    #[serde(skip)]
    pub here: bool,
}

impl MusicRequests {
    /// One answer per song, in the same order.
    pub fn flag_songs(&self, a: &Actor, songs: &[OutSong]) -> Vec<SongFlags> {
        let seen = self.seen(a);
        let single_songs = self.slskd_is_live() || self.lidarr_songs();
        songs
            .iter()
            .map(|s| {
                let here = self.have_track(&s.mbid);
                let release = s.on.as_ref();
                let whole = release.is_some_and(|r| self.have_album(&r.mbid));
                let by = s.artists.first().map(|p| p.name.as_str());
                let asked = seen
                    .song(&s.mbid, &s.title, by)
                    .and_then(|q| self.unless_over(Some(q), !here))
                    .or_else(|| {
                        let q = seen.of(MusicRequestKind::Album, &release?.mbid);
                        self.unless_over(q, !whole)
                    });
                let artist = s.artists.first().map(|p| p.name.clone());
                let ask = if whole || here {
                    None
                } else if single_songs {
                    Some(SongAsk {
                        kind: MusicRequestKind::Track,
                        mbid: s.mbid.clone(),
                        title: s.title.clone(),
                        artist,
                        primary_type: None,
                        year: None,
                    })
                } else if self.only_albums() {
                    release.map(|r| SongAsk {
                        kind: MusicRequestKind::Album,
                        mbid: r.mbid.clone(),
                        title: r.title.clone(),
                        artist,
                        primary_type: r.primary_type.clone(),
                        year: r.year,
                    })
                } else {
                    None
                };
                let coming = if ask.is_some() && asked.is_none() {
                    s.also
                        .iter()
                        .filter(|g| release.is_none_or(|r| r.mbid != **g))
                        .find_map(|g| {
                            let (q, title) = seen.titled(MusicRequestKind::Album, g)?;
                            (q.state != RequestState::Available.as_str()).then_some(Coming {
                                title,
                                state: q.state,
                            })
                        })
                } else {
                    None
                };
                SongFlags {
                    ask,
                    coming,
                    requested: asked,
                    library_album_id: release
                        .filter(|_| whole)
                        .and_then(|r| {
                            let own = self.avail.as_ref()?.album_item(&r.mbid).ok().flatten();
                            own.or_else(|| self.single_item(&r.mbid))
                        })
                        .map(|i| i.to_string()),
                    here,
                }
            })
            .collect()
    }
}
