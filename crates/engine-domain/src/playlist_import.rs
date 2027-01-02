//! Playlists made from a file (an export of another service): the songs the library has become entries of the playlist, the
//! others keep their place beside it until they arrive. They are never entries: whoever reads the playlist the usual way sees
//! only real songs.

use crate::music_requests::{CatalogAnswer, MusicTrackHit};
use crate::requests::RequestState;
use crate::{Id, NewEntry, Playlist, Result};

/// A song as the file names it. Empty or `None`: the file does not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WantedSong {
    pub title: String,
    /// All artists as one text, for reading.
    pub artist: String,
    /// The same one by one where the file keeps them apart, the first one first.
    pub artists: Vec<String>,
    pub album: String,
    /// Upper case, without dashes.
    pub isrc: Option<String>,
    pub duration_ms: Option<u64>,
}

/// A track of the library with all that tells which song it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySong {
    pub id: Id,
    pub content_key: String,
    pub title: String,
    /// The artist of the track by its tags; empty when they name none.
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    /// The artist item the album stands under: two artists of one name are two items.
    pub artist_item: Option<Id>,
    pub duration_ms: Option<u64>,
    pub isrc: Option<String>,
    /// MusicBrainz recording id.
    pub recording: Option<String>,
}

/// What became of a song of the file that was not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SongState {
    /// Not asked for.
    Missing,
    /// Asked for, its turn has not come.
    Waiting,
    /// Asked for, and nobody knows a song like this.
    Unknown,
    /// A request stands for it.
    Asked,
    /// It is an entry of the playlist.
    Here,
}

impl SongState {
    pub fn as_str(self) -> &'static str {
        match self {
            SongState::Missing => "missing",
            SongState::Waiting => "waiting",
            SongState::Unknown => "unknown",
            SongState::Asked => "asked",
            SongState::Here => "here",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "waiting" => SongState::Waiting,
            "unknown" => SongState::Unknown,
            "asked" => SongState::Asked,
            "here" => SongState::Here,
            _ => SongState::Missing,
        }
    }
}

/// What the imports of one person may hold together: several large libraries, and never the disk of the server.
pub const MAX_IMPORTS: u32 = 500;
pub const MAX_IMPORT_SONGS: u32 = 50_000;
/// Text of all those songs in bytes (an ordinary song has about 150).
pub const MAX_IMPORT_TEXT: u64 = 32 * 1024 * 1024;
/// The code of the refusal beyond that.
pub const IMPORTS_FULL: &str = "playlist_imports_full";
/// The code when songs were added since the one who decides looked.
pub const REQUEST_CHANGED: &str = "playlist_request_changed";

/// One song on its way into a playlist.
#[derive(Debug, Clone)]
pub struct ImportSlot {
    /// Names the song: the same song of a later file has the same.
    pub key: String,
    pub song: WantedSong,
    /// The track it is; `None` keeps its place.
    pub entry: Option<NewEntry>,
}

/// Where a request for all missing songs of a playlist stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupState {
    /// Nobody asked.
    None,
    /// An administrator has to say yes.
    Pending,
    Running,
    Declined,
}

impl GroupState {
    pub fn as_str(self) -> &'static str {
        match self {
            GroupState::None => "none",
            GroupState::Pending => "pending",
            GroupState::Running => "running",
            GroupState::Declined => "declined",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "pending" => GroupState::Pending,
            "running" => GroupState::Running,
            "declined" => GroupState::Declined,
            _ => GroupState::None,
        }
    }
}

/// Why a group rests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// The limit of the person is used up; it goes on when there is room again.
    Limit,
    /// Nobody is there who could bring a song, or the person may not ask any more.
    Service,
}

impl Held {
    pub fn as_str(self) -> &'static str {
        match self {
            Held::Limit => "limit",
            Held::Service => "service",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "limit" => Some(Held::Limit),
            "service" => Some(Held::Service),
            _ => None,
        }
    }
}

/// How many of the songs asked for stand where.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupCounts {
    pub total: u32,
    pub here: u32,
    /// Requested and not there yet.
    pub coming: u32,
    pub waiting: u32,
    /// Of those that wait: nobody said yes to them yet.
    pub undecided: u32,
    pub failed: u32,
    pub unknown: u32,
}

/// A playlist from a file, with the request for what is missing.
#[derive(Debug, Clone)]
pub struct PlaylistImport {
    pub id: Id,
    pub owner: Id,
    /// `None`: the playlist was deleted, the request for its songs goes on.
    pub playlist: Option<Id>,
    pub name: String,
    /// What the file was called, to know it again.
    pub source: String,
    pub group: GroupState,
    pub approved_by: Option<Id>,
    pub held: Option<Held>,
    /// When songs were asked for last; every time has its own number.
    pub asked_at: Option<i64>,
    pub counts: GroupCounts,
}

/// A song that is not there, as the playlist shows it.
#[derive(Debug, Clone)]
pub struct MissingSong {
    pub id: Id,
    /// So many entries of the playlist stand before it.
    pub gap: u32,
    pub song: WantedSong,
    pub state: SongState,
    pub request: Option<Id>,
    pub request_state: Option<RequestState>,
    pub request_error: Option<String>,
}

/// A song that is not there, for whoever looks whether it came or asks for it.
#[derive(Debug, Clone)]
pub struct OpenSong {
    pub id: Id,
    pub import: Id,
    pub owner: Id,
    pub song: WantedSong,
    pub recording: Option<String>,
    /// The request that stood for it before.
    pub request: Option<Id>,
}

/// What asking for one song came to.
#[derive(Debug, Clone, Default)]
pub struct AskedSong {
    pub recording: Option<String>,
    pub request: Option<Id>,
    /// The request was made for this song, not by somebody else before.
    pub own: bool,
}

pub trait PlaylistImportRepo: Send + Sync {
    /// Every live track of the library.
    fn library_songs(&self) -> Result<Vec<LibrarySong>>;
    /// The playlist with all its songs in order, the missing ones in their place. Refused with [`IMPORTS_FULL`], and nothing
    /// is written, when the person would have more than [`MAX_IMPORT_SONGS`] and the like; so is `extend_import`.
    fn create_import(
        &self,
        list: Playlist,
        import: Id,
        source: &str,
        slots: Vec<ImportSlot>,
    ) -> Result<()>;
    /// Puts the songs of the file the playlist never had where the file has them. Answers how many came in as entries and
    /// how many as missing. What somebody took out stays out.
    fn extend_import(&self, import: Id, slots: Vec<ImportSlot>, now: i64) -> Result<(u32, u32)>;
    fn import(&self, id: Id) -> Result<Option<PlaylistImport>>;
    fn import_of(&self, playlist: Id) -> Result<Option<PlaylistImport>>;
    /// The imports of a person, or of everybody, newest request first.
    fn imports(&self, owner: Option<Id>) -> Result<Vec<PlaylistImport>>;
    /// The names of all songs an import ever had.
    fn import_keys(&self, import: Id) -> Result<Vec<String>>;
    /// In the order of the playlist.
    fn missing_songs(&self, import: Id) -> Result<Vec<MissingSong>>;
    /// Every song without its track, of playlists that are there.
    fn open_songs(&self) -> Result<Vec<OpenSong>>;
    /// The songs are there: each becomes an entry at its place. Answers how many did.
    fn songs_arrived(&self, songs: Vec<(Id, NewEntry)>, now: i64) -> Result<u32>;
    /// Somebody takes missing songs out of the playlist.
    fn drop_missing(&self, playlist: Id, songs: &[Id]) -> Result<u32>;
    /// Every song that is missing, unknown or failed waits for its turn. With `by` all of them are approved; else the group
    /// is `Pending` as long as one of them never was.
    fn ask_missing(&self, import: Id, by: Option<Id>, now: i64) -> Result<u32>;
    /// A yes to every song that waits now. `NotFound` when nothing is to be decided any more. `seen` is
    /// the `asked_at` it was decided on: refused with [`REQUEST_CHANGED`] when songs were added since.
    fn approve_group(&self, import: Id, by: Id, seen: Option<i64>) -> Result<()>;
    fn set_held(&self, import: Id, held: Option<Held>) -> Result<()>;
    /// What waits goes back to missing; with `Declined` only what nobody approved. Answers the requests the group itself made
    /// that are not over.
    fn stop_group(&self, import: Id, state: GroupState) -> Result<Vec<Id>>;
    /// The next approved song of every group, the group that waits longest first.
    fn next_songs(&self) -> Result<Vec<OpenSong>>;
    fn song_asked(&self, song: Id, state: SongState, asked: AskedSong) -> Result<()>;
    /// Requests groups made since then that are still on their way.
    fn young_requests(&self, since: i64) -> Result<u32>;
    /// Requests groups made for songs that came another way, while nothing loads for them: `(owner, request)`.
    fn needless_requests(&self) -> Result<Vec<(Id, Id)>>;
    /// Is the request one of a group?
    fn in_group(&self, request: Id) -> Result<bool>;
    /// Forgets imports without playlist and without request.
    fn tidy_imports(&self) -> Result<()>;
}

/// Finds a song of a file outside. Nobody waits for it: it comes after everything else.
pub trait SongFinder: Send + Sync {
    /// By its ISRC.
    fn by_isrc(&self, isrc: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>>;
    fn by_name(&self, artist: &str, title: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>>;
}

/// An ISRC as 12 signs in upper case; `None` when it is none.
pub fn clean_isrc(t: &str) -> Option<String> {
    let c: String = t
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .take(13)
        .collect::<String>()
        .to_ascii_uppercase();
    let b = c.as_bytes();
    (b.len() == 12
        && b[..2].iter().all(u8::is_ascii_alphabetic)
        && b[2..5].iter().all(u8::is_ascii_alphanumeric)
        && b[5..].iter().all(u8::is_ascii_digit))
    .then_some(c)
}
