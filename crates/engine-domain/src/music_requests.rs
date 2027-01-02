//! Music requests ("Musikanfragen"): their own area next to the video requests, the two are
//! kept apart.
//!
//! Own kinds, own table, own rights bit set and own quota. Only the state machine
//! ([`RequestState`] and `transition`) is shared with the video area. Pure: no I/O.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::requests::RequestState;
use crate::{Id, Result};

/// The two request areas. They never share a row, a right or a quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestArea {
    Video,
    Music,
}

impl RequestArea {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestArea::Video => "video",
            RequestArea::Music => "music",
        }
    }
}

impl FromStr for RequestArea {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "video" => Ok(RequestArea::Video),
            "music" => Ok(RequestArea::Music),
            o => Err(format!("unknown request area {o:?}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MusicRequestKind {
    Artist,
    Album,
    Track,
}

impl MusicRequestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MusicRequestKind::Artist => "artist",
            MusicRequestKind::Album => "album",
            MusicRequestKind::Track => "track",
        }
    }
}

impl FromStr for MusicRequestKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "artist" => Ok(MusicRequestKind::Artist),
            "album" => Ok(MusicRequestKind::Album),
            "track" => Ok(MusicRequestKind::Track),
            o => Err(format!("unknown music request kind {o:?}")),
        }
    }
}

/// One request for music. `mbid` is the MusicBrainz id of the artist, release group or recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicRequest {
    pub id: Id,
    pub user_id: Id,
    pub kind: MusicRequestKind,
    pub mbid: String,
    pub title: String,
    /// The artist's name for an album or a track.
    pub artist: Option<String>,
    pub state: RequestState,
    pub approved_by: Option<Id>,
    pub created_at: i64,
    pub updated_at: i64,
    pub error: Option<String>,
}

/// What a user may do with music requests. Own bit values: nothing here is a Seerr bit and a
/// video right never sets one of these (setting keys `music_requests.rights.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MusicRequestPerm(u32);

impl MusicRequestPerm {
    pub const NONE: Self = Self(0);
    pub const REQUEST: Self = Self(1);
    pub const AUTO_APPROVE: Self = Self(2);
    pub const MANAGE: Self = Self(4);
    pub const VIEW: Self = Self(8);
    pub const ALL: Self = Self(1 | 2 | 4 | 8);

    /// Unknown bits are dropped.
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }
    pub const fn bits(self) -> u32 {
        self.0
    }
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl std::ops::BitOr for MusicRequestPerm {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        self.union(o)
    }
}

/// The server-wide music quota (`music_requests.quota`): requests per `days`; `None` = no limit,
/// which is how a server starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct MusicQuotaDefaults {
    pub albums: Option<u32>,
    pub days: u32,
}

impl Default for MusicQuotaDefaults {
    fn default() -> Self {
        MusicQuotaDefaults {
            albums: None,
            days: 7,
        }
    }
}

/// A user's music rights: the bits plus the quota. Managers and administrators are not limited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicRights {
    pub perm: MusicRequestPerm,
    pub quota_albums: Option<u32>,
    pub quota_days: u32,
    /// The quota follows the server default instead of the two values above.
    pub quota_inherit: bool,
}

impl Default for MusicRights {
    fn default() -> Self {
        let q = MusicQuotaDefaults::default();
        MusicRights {
            // Like video requests: everybody sees the others' requests.
            perm: MusicRequestPerm::REQUEST.union(MusicRequestPerm::VIEW),
            quota_albums: q.albums,
            quota_days: q.days,
            quota_inherit: true,
        }
    }
}

impl MusicRights {
    pub fn admin() -> Self {
        MusicRights {
            perm: MusicRequestPerm::ALL,
            quota_albums: None,
            quota_days: 7,
            quota_inherit: false,
        }
    }
    pub fn can_request(&self) -> bool {
        self.perm.contains(MusicRequestPerm::REQUEST) || self.manage()
    }
    pub fn auto_approves(&self) -> bool {
        self.perm.contains(MusicRequestPerm::AUTO_APPROVE) || self.manage()
    }
    pub fn manage(&self) -> bool {
        self.perm.contains(MusicRequestPerm::MANAGE)
    }
    pub fn view_all(&self) -> bool {
        self.perm.contains(MusicRequestPerm::VIEW) || self.manage()
    }
    /// The quota values of the server default, for a row that follows it.
    pub fn with_defaults(mut self, d: MusicQuotaDefaults) -> Self {
        if self.quota_inherit {
            self.quota_albums = d.albums;
            self.quota_days = d.days;
        }
        self
    }
    /// The row as stored: a row that follows the default leaves the quota out.
    pub fn stored(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if self.quota_inherit
            && let Some(m) = v.as_object_mut()
        {
            m.remove("quotaAlbums");
            m.remove("quotaDays");
        }
        v
    }
}

impl Serialize for MusicRights {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Out {
            perm: u32,
            request: bool,
            auto_approve: bool,
            manage: bool,
            view: bool,
            quota_albums: Option<u32>,
            quota_days: u32,
            quota_inherit: bool,
        }
        Out {
            perm: self.perm.bits(),
            request: self.can_request(),
            auto_approve: self.auto_approves(),
            manage: self.manage(),
            view: self.view_all(),
            quota_albums: self.quota_albums,
            quota_days: self.quota_days,
            quota_inherit: self.quota_inherit,
        }
        .serialize(s)
    }
}

fn double_option<'de, D, T>(d: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

impl<'de> Deserialize<'de> for MusicRights {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct In {
            perm: Option<u32>,
            #[serde(deserialize_with = "double_option")]
            quota_albums: Option<Option<u32>>,
            quota_days: Option<u32>,
            quota_inherit: Option<bool>,
        }
        let i = In::deserialize(d)?;
        let base = MusicRights::default();
        let own_quota = i.quota_albums.is_some() || i.quota_days.is_some();
        Ok(MusicRights {
            perm: i
                .perm
                .map_or(base.perm, MusicRequestPerm::from_bits_truncate),
            quota_albums: i.quota_albums.unwrap_or(base.quota_albums),
            quota_days: i.quota_days.unwrap_or(base.quota_days),
            quota_inherit: i.quota_inherit.unwrap_or(!own_quota),
        })
    }
}

/// How the note of a request begins whose search found nothing so far; it is looked for again later.
pub const NOTHING_FOUND: &str = "Die Suche hat nichts Passendes gefunden.";

#[derive(Debug, Clone, Default)]
pub struct MusicRequestFilter {
    /// Without the songs somebody asked for as a whole playlist: those have one line of their own.
    pub no_groups: bool,
    pub user: Option<Id>,
    pub state: Option<RequestState>,
    pub limit: u32,
    pub offset: u32,
}

/// Does this step wake up a request that was over (declined or failed), so that it is fetched after
/// all? Only then can a second request for the same exist beside it.
pub fn comes_back(from: RequestState, to: RequestState) -> bool {
    !from.is_active()
        && matches!(
            to,
            RequestState::Pending | RequestState::Approved | RequestState::Processing
        )
}

pub trait MusicRequestRepo: Send + Sync {
    /// Inserts unless an active request (not declined or failed) for the same kind and `mbid`
    /// exists; that one is returned. Check and insert are one transaction.
    fn insert_unique(&self, r: &MusicRequest) -> Result<Option<MusicRequest>>;
    /// The same for something that was there once and is not (or not whole) any more: a request
    /// that ended as available does not stand in the way.
    fn insert_again(&self, r: &MusicRequest) -> Result<Option<MusicRequest>>;
    fn get(&self, id: Id) -> Result<MusicRequest>;
    /// Writes state, approver, time and error only while the stored state is still `expected`
    /// (compare-and-set). `false`: somebody else changed it first, or a declined or failed request
    /// would come back (see [`comes_back`]) while another active one asks for the same (an older
    /// one that ended as available does not count).
    fn update_if_state(&self, r: &MusicRequest, expected: RequestState) -> Result<bool>;
    fn delete(&self, id: Id) -> Result<()>;
    /// Deletes only while the stored state is still `expected`. `false`: somebody else changed or
    /// deleted it first, nothing was deleted.
    fn delete_if_state(&self, id: Id, expected: RequestState) -> Result<bool>;
    /// Newest first.
    fn list(&self, f: &MusicRequestFilter) -> Result<Vec<MusicRequest>>;
    /// Requests the user made since `since` (Unix ms), for the music quota.
    fn count_since(&self, user: Id, since: i64) -> Result<u32>;
}

/// How much of an album the library holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AlbumHeld {
    /// Its different live tracks.
    pub tracks: u32,
    /// The highest track numbers of its discs together: so many it has at least. 0: no numbers.
    pub at_least: u32,
}

/// A song the library has: what is needed to tell whether it is the one somebody asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongThere {
    pub title: String,
    pub album: String,
    /// The artist of the album.
    pub artist: String,
    /// 0: not known.
    pub length_ms: u64,
    pub path: std::path::PathBuf,
}

/// What the library already holds, matched by MusicBrainz id (never by name).
pub trait MusicAvailabilityRepo: Send + Sync {
    /// An album with this release group id and at least one live track file.
    fn album_in_library(&self, release_group: &str) -> Result<bool>;
    /// How much of that album is there.
    fn album_held(&self, release_group: &str) -> Result<AlbumHeld> {
        Ok(AlbumHeld {
            tracks: if self.album_in_library(release_group)? {
                u32::MAX
            } else {
                0
            },
            at_least: 0,
        })
    }
    /// Has the library read all of these files, which the engine brought in for the album or song
    /// `mbid`? Then it also notes that number on what they became, where their tags name none.
    fn link_imported(
        &self,
        _files: &[std::path::PathBuf],
        _kind: MusicRequestKind,
        _mbid: &str,
        _now: i64,
    ) -> Result<bool> {
        Ok(false)
    }
    /// The library's own files behind paths as somebody else sees them, from below their root
    /// folder: two programs often see one folder at two places. `None` while the library does not
    /// have all of them, or when one fits more than one file.
    fn files_ending(
        &self,
        _tails: &[std::path::PathBuf],
    ) -> Result<Option<Vec<std::path::PathBuf>>> {
        Ok(None)
    }
    /// The same for the one file of a single, whose tags may name the album the song is also on: the
    /// number of the song goes to the track, that of the single only to an album that is this single and
    /// nothing else. Answers the recording ids the track carries then; `None` until the library has read it.
    fn link_song(
        &self,
        _file: &std::path::Path,
        _single: &str,
        _title: &str,
        _recording: &str,
        _now: i64,
    ) -> Result<Option<Vec<String>>> {
        Ok(None)
    }
    /// Live songs whose title begins with this word.
    fn songs_from(&self, _word: &str) -> Result<Vec<SongThere>> {
        Ok(Vec::new())
    }
    /// The album a song with one of these recording ids is on.
    fn song_album(&self, _recordings: &[String]) -> Result<Option<crate::Id>> {
        Ok(None)
    }
    /// An artist with this id that has at least one album with a live track file.
    fn artist_in_library(&self, artist: &str) -> Result<bool>;
    /// Has anybody ever played the song in a file whose path ends like this, liked it or its album, or put it into a list?
    /// `true` also when nobody can tell.
    fn file_used(&self, _tail: &std::path::Path) -> Result<bool> {
        Ok(true)
    }
    /// The same of a song, in whatever file it is or was: by its recording, or by its title and artist.
    fn song_used(&self, _recording: &str, _title: &str, _artist: &str) -> Result<bool> {
        Ok(true)
    }
    /// The titles of all songs a playlist from a file still misses, with their recordings as far as they are known.
    fn songs_missed(&self) -> Result<Vec<(String, Option<String>)>>;
    /// Title, artist and album of every song of a playlist from a file that was asked for and has no request yet.
    fn songs_awaited(&self) -> Result<Vec<(String, String, String)>> {
        Ok(Vec::new())
    }
    /// The live track files of the album with this release group id (empty when it is not in
    /// the library). Used to tell a lossy copy from a lossless one.
    fn album_files(&self, _release_group: &str) -> Result<Vec<std::path::PathBuf>> {
        Ok(Vec::new())
    }
    /// A live track file for this MusicBrainz recording id. Matched by id like the rest; a file
    /// whose tags carry no recording id is not found here.
    fn track_in_library(&self, _recording: &str) -> Result<bool> {
        Ok(false)
    }
    /// The library album item behind `album_in_library` (for "open it" links).
    fn album_item(&self, _release_group: &str) -> Result<Option<crate::Id>> {
        Ok(None)
    }
    /// The library artist item behind `artist_in_library`.
    fn artist_item(&self, _artist: &str) -> Result<Option<crate::Id>> {
        Ok(None)
    }
}

/// One artist found by the request search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicArtistHit {
    pub mbid: String,
    pub name: String,
    pub disambiguation: Option<String>,
    pub country: Option<String>,
}

/// One album (MusicBrainz release group) found by the request search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicAlbumHit {
    /// Release group id: what a request for the album carries.
    pub mbid: String,
    pub title: String,
    pub artist: Option<String>,
    pub artist_mbid: Option<String>,
    /// `Album`, `Single`, `EP`, ...
    pub primary_type: Option<String>,
    /// `Live`, `Remix`, `Compilation`, `Soundtrack`, ... (empty for a plain studio release), so a
    /// client can keep them apart from the studio albums.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_types: Vec<String>,
    pub year: Option<i32>,
    /// `yyyy-mm-dd` of the first release when MusicBrainz knows the whole day (may lie ahead).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    /// The engine's own cover route (`/swiftly/v1/music/cover/...`); a 404 means "no cover".
    pub cover_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicSearchResult {
    pub artists: Vec<MusicArtistHit>,
    pub albums: Vec<MusicAlbumHit>,
}

pub type CatalogFut<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<MusicSearchResult>> + Send + 'a>>;

/// One future of the catalog that answers with `T`.
pub type CatalogAnswer<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>;

/// One recording (a track) found by the request search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTrackHit {
    /// Recording id: what a request for the track carries.
    pub mbid: String,
    pub title: String,
    pub artist: Option<String>,
    pub artist_mbid: Option<String>,
    /// Release group id of the first release the recording is on.
    pub album_mbid: Option<String>,
    pub album_title: Option<String>,
    pub duration_ms: Option<u64>,
    /// The engine's own cover route of the album; a 404 means "no cover".
    pub cover_url: Option<String>,
}

/// One track line of an album page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumTrackLine {
    /// Recording id; `None` when MusicBrainz gives none (the line can not be requested alone).
    pub mbid: Option<String>,
    pub disc: u32,
    pub number: u32,
    pub title: String,
    pub duration_ms: Option<u64>,
}

/// An album with its track list, for the detail page of the request area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicAlbumDetail {
    pub album: MusicAlbumHit,
    pub tracks: Vec<AlbumTrackLine>,
}

/// An artist with the albums MusicBrainz knows (albums, EPs, singles), newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicArtistDetail {
    pub artist: MusicArtistHit,
    pub albums: Vec<MusicAlbumHit>,
}

/// What is known of an artist by now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistSoFar {
    pub detail: MusicArtistDetail,
    /// These are all albums, EPs and singles the catalog has.
    pub whole: bool,
    /// The rest is being read: ask again in a moment.
    pub reading: bool,
}

/// What a search found by now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchSoFar {
    pub found: MusicSearchResult,
    /// Artists and albums were both looked for and answered.
    pub whole: bool,
    /// The rest is being asked for: ask again in a moment.
    pub reading: bool,
}

/// The most heard songs of an artist as far as they are known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongsSoFar {
    pub songs: Vec<OutSong>,
    /// `false`: more is being read, the order may still change.
    pub whole: bool,
}

/// What the track download needs to know about a recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackFacts {
    pub title: String,
    pub artist: Option<String>,
    /// Title of the first release the recording is on (names the import folder).
    pub album: Option<String>,
    pub year: Option<i32>,
    /// 0 when MusicBrainz knows none.
    pub length_ms: u64,
}

/// The text search behind the music request page (MusicBrainz in production). The methods after
/// `search` have defaults so a catalog that only knows artists and albums still works.
pub trait MusicCatalog: Send + Sync {
    fn search(&self, text: &str) -> CatalogFut<'_>;
    /// The same without waiting for the slower half.
    fn search_so_far(&self, text: &str) -> CatalogAnswer<'_, SearchSoFar> {
        let all = self.search(text);
        Box::pin(async move {
            Ok(SearchSoFar {
                found: all.await?,
                whole: true,
                reading: false,
            })
        })
    }
    /// What was found for this text before, or is being found now. Asks nobody.
    fn search_kept(&self, _text: &str) -> Option<SearchSoFar> {
        None
    }
    /// Recordings by free text, best first.
    fn search_tracks(&self, _text: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// An album by release group id; `None` when MusicBrainz does not know it.
    fn album_detail(&self, _release_group: &str) -> CatalogAnswer<'_, Option<MusicAlbumDetail>> {
        Box::pin(async { Ok(None) })
    }
    /// An artist by id with their albums; `None` when MusicBrainz does not know it.
    fn artist_detail(&self, _artist: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        Box::pin(async { Ok(None) })
    }
    /// The same without waiting for the last page: what is kept from before, or the first albums.
    fn artist_so_far(&self, artist: &str) -> CatalogAnswer<'_, Option<ArtistSoFar>> {
        let all = self.artist_detail(artist);
        Box::pin(async move {
            Ok(all.await?.map(|detail| ArtistSoFar {
                detail,
                whole: true,
                reading: false,
            }))
        })
    }
}

/// What the matcher needs to know about an album: how many tracks it has and how long they run
/// together (the usual edition, see `engine-meta`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumTracks {
    pub title: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub track_count: u32,
    /// Sum of the track lengths in milliseconds; 0 when MusicBrainz knows none.
    pub total_ms: u64,
}

/// A release a recording is on, as MusicBrainz lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongPlace {
    /// Release group id.
    pub group: String,
    /// Release id.
    pub release: String,
    pub title: String,
    pub primary_type: Option<String>,
    /// Songs on it, all discs together.
    pub tracks: u32,
    /// As [`SongRelease::grade`]: 0 is a plain one, more is a soundtrack, a sampler, a live album or remixes.
    pub grade: u8,
    /// The length of the recording; 0 when MusicBrainz knows none.
    pub length_ms: u64,
}

pub type AlbumFut<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<AlbumTracks>>> + Send + 'a>>;

/// The track list behind an album request (MusicBrainz in production). `None`: unknown album.
pub trait MusicAlbumInfo: Send + Sync {
    fn tracks(&self, release_group: &str) -> AlbumFut<'_>;
    /// Title, artist, album and length of a recording (for a track download). `None`: unknown.
    fn track_facts(&self, _recording: &str) -> CatalogAnswer<'_, Option<TrackFacts>> {
        Box::pin(async { Ok(None) })
    }
    /// The official releases a recording is on, the one to take first: a plain one before a sampler, then the one with the
    /// fewest songs.
    fn song_places(&self, _recording: &str) -> CatalogAnswer<'_, Vec<SongPlace>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// The same for another recording of the same song by the same artist, for one whose own releases are of no use.
    fn same_song_places(
        &self,
        _recording: &str,
        _title: &str,
        _artist: &str,
    ) -> CatalogAnswer<'_, Vec<SongPlace>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// An artist with their albums, EPs and singles (the discography behind an artist request
    /// that no Lidarr takes). `None`: unknown artist.
    fn artist_albums(&self, _artist: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        Box::pin(async { Ok(None) })
    }
}

/// One album (release group) a library artist put out lately ("Neu erschienen").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicNewRelease {
    /// Release group id.
    pub mbid: String,
    pub title: String,
    pub artist: Option<String>,
    pub artist_mbid: String,
    /// `Album`, `Single` or `EP`.
    pub primary_type: Option<String>,
    /// First release date, `YYYY-MM-DD`.
    pub released_on: String,
    /// The engine's own cover route (`/swiftly/v1/music/cover/...`); a 404 means "no cover".
    pub cover_url: String,
}

pub type ReleasesFut<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<MusicNewRelease>>> + Send + 'a>>;

/// What artists put out since a day (MusicBrainz in production): one call answers for a batch of
/// artist ids, answers are cached and paced by the one MusicBrainz limiter.
pub trait NewReleaseCatalog: Send + Sync {
    /// `since` is `YYYY-MM-DD`. At most [`NEW_RELEASE_BATCH`] ids per call.
    fn recent(&self, artist_mbids: Vec<String>, since: String) -> ReleasesFut<'_>;
}

/// One artist of the sitewide charts ("Beliebte Künstler").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTopArtist {
    /// MusicBrainz artist id: what an artist request carries.
    pub mbid: String,
    pub name: String,
    pub listen_count: u64,
}

pub type TopArtistsFut<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<MusicTopArtist>>> + Send + 'a>>;

/// The most listened-to artists worldwide (ListenBrainz in production, no key). Answers are cached
/// for a day; a failed ask is an error the caller turns into an empty row.
pub trait TopArtistCatalog: Send + Sync {
    fn top(&self) -> TopArtistsFut<'_>;
}

/// Somebody on a song, by MusicBrainz id: every one of them has a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutPerson {
    /// `None` where only the name is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
    pub name: String,
}

/// What brings a song: its single, or else an EP or album it is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongRelease {
    /// Release group id: what a request for it carries.
    pub mbid: String,
    pub title: String,
    /// `Single`, `EP` or `Album`.
    pub primary_type: Option<String>,
    pub year: Option<i32>,
    /// How far it is from the plain official release, 0 is one; a live album, a sampler, remixes
    /// and unofficial ones are further.
    #[serde(default)]
    pub grade: u8,
}

/// A song of the outside catalogues: from the charts, of an artist, or found by a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutSong {
    /// Recording id.
    pub mbid: String,
    pub title: String,
    pub artists: Vec<OutPerson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// `None` until somebody looked it up ([`SongCatalog::song`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<SongRelease>,
    /// The other release groups it is on: who asks for one of them gets the song, too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    /// The release group of the album the song first came on: its cover is the one people know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// A release (not a group) whose front cover the Cover Art Archive has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

/// What the library knows of somebody without a MusicBrainz id, to tell who it is. It is compared
/// here and never sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownBy {
    /// Songs with their length in milliseconds.
    pub songs: Vec<(String, Option<u64>)>,
    pub albums: Vec<String>,
}

/// The time a chart counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartRange {
    #[default]
    Week,
    Month,
    Year,
    AllTime,
}

impl ChartRange {
    pub fn as_str(self) -> &'static str {
        match self {
            ChartRange::Week => "week",
            ChartRange::Month => "month",
            ChartRange::Year => "year",
            ChartRange::AllTime => "all_time",
        }
    }
}

/// Songs outside the library: ListenBrainz says how much they are heard, MusicBrainz what they are.
/// Answers are kept; an old one is given at once while a new one is fetched. `Busy`: it is on its
/// way, ask again.
pub trait SongCatalog: Send + Sync {
    /// The most heard songs worldwide, most first, a few per artist at most.
    fn charts(&self, range: ChartRange) -> CatalogAnswer<'_, Vec<OutSong>>;
    /// The songs of an artist that are heard most.
    fn popular(&self, artist: &str) -> CatalogAnswer<'_, Vec<OutSong>>;
    /// The same without waiting for the last of them: what is kept from before, or the first ones.
    fn popular_so_far(&self, artist: &str) -> CatalogAnswer<'_, SongsSoFar> {
        let all = self.popular(artist);
        Box::pin(async move {
            Ok(SongsSoFar {
                songs: all.await?,
                whole: true,
            })
        })
    }
    /// Songs by free text, best first.
    fn find(&self, text: &str) -> CatalogAnswer<'_, Vec<OutSong>>;
    /// The same without waiting for the slower source: the first ones, or what is kept from before.
    fn find_so_far(&self, text: &str) -> CatalogAnswer<'_, SongsSoFar> {
        let all = self.find(text);
        Box::pin(async move {
            Ok(SongsSoFar {
                songs: all.await?,
                whole: true,
            })
        })
    }
    /// One song with what brings it. `None`: unknown.
    fn song(&self, recording: &str) -> CatalogAnswer<'_, Option<OutSong>>;
    /// Who is heard by the same people, closest first.
    fn similar(&self, artist: &str) -> CatalogAnswer<'_, Vec<MusicArtistHit>>;
    /// False: this server does not ask who is similar.
    fn knows_similar(&self) -> bool {
        true
    }
    /// The MusicBrainz id of `name`, told apart by what they made. `None`: nobody by that name made
    /// it, or it is not sure who. Only the name goes out.
    fn person(&self, name: &str, by: KnownBy) -> CatalogAnswer<'_, Option<String>>;
}

/// The same song under another spelling: without the guests in its title and the notes about a
/// remaster or a clean, album or single version. A live or remixed one stays another song.
pub fn song_key(title: &str) -> String {
    let lower = title.to_lowercase();
    let mut kept = String::new();
    let mut rest = lower.as_str();
    while !rest.is_empty() {
        let Some(open) = rest.find(['(', '[']) else {
            kept.push_str(&bare(rest));
            break;
        };
        kept.push_str(&bare(&rest[..open]));
        let (inner, after) = bracket(&rest[open + 1..]);
        if !names_guests(inner) && !says_nothing_new(inner) {
            kept.push(' ');
            kept.push_str(inner);
        }
        kept.push(' ');
        rest = after;
    }
    let k: String = kept.chars().filter(|c| c.is_alphanumeric()).collect();
    if k.is_empty() { lower } else { k }
}

/// What stands in a bracket that is open, and what comes after it.
fn bracket(s: &str) -> (&str, &str) {
    let mut depth = 1;
    for (at, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return (&s[..at], &s[at + 1..]);
        }
    }
    (s, "")
}

/// Words outside brackets without a guest clause and without " - Remastered 2011".
fn bare(s: &str) -> String {
    s.split(" - ")
        .enumerate()
        .filter(|(i, part)| *i == 0 || !says_nothing_new(part))
        .map(|(_, part)| {
            let cut = [" feat.", " feat ", " ft.", " ft ", " featuring "]
                .iter()
                .filter_map(|w| part.find(w))
                .min();
            match cut {
                Some(at) if !part[..at].trim().is_empty() => &part[..at],
                _ => part,
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn names_guests(s: &str) -> bool {
    let first = s.split_whitespace().next().unwrap_or_default();
    ["feat.", "feat", "ft.", "ft", "featuring", "with"].contains(&first)
}

/// A note that makes no other song of it: "2011 Remaster", "Album Version", "Clean".
fn says_nothing_new(s: &str) -> bool {
    let words: Vec<&str> = s
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let says = |l: &[&str]| words.iter().any(|w| l.contains(w));
    (says(&["remaster", "remastered", "clean", "explicit"])
        || (says(&["album", "single"]) && says(&["version"])))
        && words.iter().all(|w| {
            [
                "remaster",
                "remastered",
                "clean",
                "explicit",
                "album",
                "single",
                "version",
                "digital",
                "digitally",
                "original",
                "mono",
                "stereo",
                "edition",
                "anniversary",
            ]
            .contains(w)
                || w.starts_with(|c: char| c.is_ascii_digit())
        })
}

/// A cover picture the engine hands to the browser itself (the browser never talks to the
/// cover archive: its content security policy keeps outside hosts out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverImage {
    pub bytes: Vec<u8>,
    /// `image/jpeg`, `image/png`, `image/webp` or `image/gif`, from the bytes (never from the host).
    pub content_type: &'static str,
}

pub type CoverFut<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<CoverImage>>> + Send + 'a>>;

/// The front cover of a MusicBrainz release or release group. The caller gives only the kind and
/// the id, never an address, so nobody can make the server fetch a free URL.
pub trait CoverSource: Send + Sync {
    /// `release_group`: true for a release group id, false for a release id. `size` is 250 or 500.
    /// `Ok(None)` when there is no cover.
    fn cover(&self, release_group: bool, mbid: String, size: u16) -> CoverFut<'_>;
}

/// A picture of an artist that is not in the library, for the "Beliebte Künstler" row. The caller
/// gives only the MusicBrainz id; the engine finds the picture itself and serves it from its own
/// address, so the page never talks to an outside host.
pub trait ArtistPictureSource: Send + Sync {
    /// `Ok(None)` when no picture is known for this artist.
    fn picture(&self, mbid: String) -> CoverFut<'_>;
}

/// The wide picture for the head of an artist's page, from the Lidarr the admin connected. The caller gives only the MusicBrainz id.
pub trait ArtistWideSource: Send + Sync {
    /// `Ok(None)` when there is none: no Lidarr, an artist it does not have, or one without such a picture.
    fn wide(&self, mbid: String) -> CoverFut<'_>;
}

/// Most artist ids one `recent` call takes.
pub const NEW_RELEASE_BATCH: usize = 20;

/// Fixing the match of a library album or artist by hand (Identify): search MusicBrainz, then pin
/// the chosen id. Blocking, like [`crate::Identifier`]: the adapter runs the HTTP calls.
pub trait MusicIdentifier: Send + Sync {
    /// Release groups for an album title, narrowed by the artist name when there is one.
    fn search_albums(&self, title: &str, artist: Option<&str>) -> Result<Vec<MusicAlbumHit>>;
    /// Artists by name.
    fn search_artists(&self, name: &str) -> Result<Vec<MusicArtistHit>>;
    /// Looks the group (or, without one, the release) up first, then pins the ids as a match by
    /// hand and takes title, year and front cover; a rescan keeps all of it.
    fn apply_album(
        &self,
        item: Id,
        release_group: Option<&str>,
        release: Option<&str>,
    ) -> Result<()>;
    /// Looks the artist up first, then pins the id as a match by hand and takes the name.
    fn apply_artist(&self, item: Id, artist: &str) -> Result<()>;
}

#[cfg(test)]
mod song_key_tests {
    use super::song_key;

    #[test]
    fn guests_and_notes_go_what_makes_another_song_stays() {
        for same in [
            "Lied (feat. Jo)",
            "LIED [ft. Jo & Pola]",
            "Lied feat. Jo",
            "Lied (with Jo)",
            "Lied (Clean)",
            "Lied (Album Version)",
            "Lied (Remastered)",
            "Lied (2011 Remaster)",
            "Lied - Remastered 2011",
            "Lied - 2009 Digital Remaster",
            "Lied [Remastered 2015] (feat. Jo)",
            "Lied (40th Anniversary Remaster)",
        ] {
            assert_eq!(song_key(same), "lied", "{same}");
        }
        for other in [
            "Lied (feat. Jo) [Remix]",
            "Lied (feat. Jo) (Live)",
            "Lied feat. Jo (Remix)",
            "Lied feat. Jo - Remix",
            "Lied (Live)",
            "Lied (Remastered Remix)",
            "Lied (Taylor's Version)",
            "Lied - Live 2011",
            "Lied (2011)",
        ] {
            assert_ne!(song_key(other), "lied", "{other}");
        }
        assert_eq!(song_key("(Feat"), "(feat");
        assert_eq!(song_key("!!!"), "!!!");
    }
}
