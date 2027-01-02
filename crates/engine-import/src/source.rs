//! The source-neutral snapshot the importer works on, and the [`SourceReader`] trait that fills it.
//! Jellyfin is the first reader (`jellyfin.rs`); Emby and Plex plug in the same way.

use std::collections::{BTreeMap, HashMap, HashSet};

use engine_domain::{ItemKind, LibraryKind, Provider, Result, UnratedItem};
use swiftly_proto::Id;

/// Reads one media server's data (a database copy or an API) into a [`SrcDb`]. Read-only.
pub trait SourceReader {
    /// Short source name for notes and logs, e.g. `jellyfin`.
    fn name(&self) -> &'static str;
    fn read(&self) -> Result<SrcDb>;
    /// Enough for the steps before the move: the libraries, the people, and where every title lies.
    /// Never enough to bring anybody's rights or marks over. A source that is quick reads everything.
    fn read_places(&self) -> Result<SrcDb> {
        self.read()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SrcKind {
    Movie,
    Series,
    Season,
    Episode,
}

impl SrcKind {
    pub fn label(self) -> &'static str {
        match self {
            SrcKind::Movie => "movie",
            SrcKind::Series => "series",
            SrcKind::Season => "season",
            SrcKind::Episode => "episode",
        }
    }

    /// The path of such a title is a file, not a folder.
    pub fn has_file(self) -> bool {
        matches!(self, SrcKind::Movie | SrcKind::Episode)
    }
}

/// Somebody signed in on a device. Only the hash of the token is ever kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrcSignIn {
    pub user: Id,
    pub hash: String,
    pub app: String,
    pub version: String,
    pub name: String,
    pub device: String,
    pub created_ms: i64,
    pub seen_ms: i64,
}

/// A key another program uses. Only its hash is ever kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrcKey {
    pub name: String,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub struct SrcUser {
    pub id: Id,
    pub name: String,
    /// The stored hash text; only ever compared and copied, never logged.
    pub password: Option<String>,
    pub max_rating: Option<i64>,
    /// An age limit given as a rating label (`PG`, `TV-14`, `FSK 12`); wins over `max_rating`.
    pub rating_label: Option<String>,
    /// `BlockUnratedItems`: Jellyfin `UnratedItem` names (`Movie`, `Series`, ...).
    pub block_unrated: Vec<String>,
    /// The source has that setting, so an empty list means "unrated titles stay visible" (Plex
    /// has none: there an age limit hides them).
    pub unrated_by_list: bool,
    /// `RemoteClientBitrateLimit` in bit/s; `None` or 0 = no limit.
    pub remote_bitrate_limit: Option<i64>,
    /// `PermissionKind` value -> allowed.
    pub perms: HashMap<i64, bool>,
    /// `EnabledFolders` preference: collection-folder ids.
    pub folders: Vec<Id>,
    /// `BlockedMediaFolders` (older servers): when there is one, the person sees every library but
    /// these, whatever `folders` and the "all folders" right say.
    pub blocked_folders: Vec<Id>,
    pub has_avatar: bool,
    /// `ImageInfos.Path` of the user's avatar (a path inside the Jellyfin config folder).
    pub avatar_path: Option<String>,
    /// Policy fields beyond the `PermissionKind` list; empty/`None` = the engine default.
    pub rights: SrcRights,
}

/// One `AccessSchedules` row: day name and the window in hours (fractions allowed).
#[derive(Debug, Clone, PartialEq)]
pub struct SrcSchedule {
    pub day: String,
    pub start_hour: f64,
    pub end_hour: f64,
}

/// The rights a source gives besides the `PermissionKind` flags.
#[derive(Debug, Clone, Default)]
pub struct SrcRights {
    pub blocked_tags: Vec<String>,
    pub allowed_tags: Vec<String>,
    pub schedules: Vec<SrcSchedule>,
    pub enable_all_devices: Option<bool>,
    pub enabled_devices: Vec<String>,
    pub max_active_sessions: Option<i64>,
    pub login_attempts_before_lockout: Option<i64>,
    /// Watching together; only Jellyfin knows it.
    pub sync_play_access: Option<engine_domain::SyncPlayAccess>,
    pub enable_content_deletion: Option<bool>,
    pub deletion_folders: Vec<Id>,
    /// The second half of an age limit (Jellyfin `MaxParentalRatingSubScore`): only counts for a
    /// title whose score is exactly the limit.
    pub max_sub_rating: Option<i64>,
    /// Folders inside a library the person may not see (Emby `ExcludedSubFolders`).
    pub excluded: Vec<SrcExcluded>,
    /// Libraries hidden as a whole by a tag on the library itself.
    pub closed: Vec<Id>,
    /// Some of their rights could not be read, so nobody knows what they were kept from: they get no
    /// library until the administrator gives them one.
    pub unknown: bool,
}

/// One folder that is hidden from a person inside a library they may see.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SrcExcluded {
    /// `None`: the source did not say which library, so no library is certain any more.
    pub library: Option<Id>,
    /// `None`: not known which folder, so the whole library counts as hidden.
    pub path: Option<String>,
}

/// What decides on the old server, besides its library, whether a person sees a title.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SrcMark {
    /// The rating text that counts there (a custom one before the official one).
    pub rating: Option<String>,
    /// What the server made of it, inherited ratings included; `None` = unrated or not said.
    pub score: Option<i64>,
    pub sub: Option<i64>,
    /// Its own tags and those it inherits.
    pub tags: Vec<String>,
}

impl SrcMark {
    /// The marks of a database row: `custom` counts before `official`, tags are `|` apart.
    pub fn new(custom: Option<String>, official: Option<String>, tags: Option<&str>) -> SrcMark {
        let text = |t: Option<String>| t.filter(|t| !t.trim().is_empty());
        let mut m = SrcMark {
            rating: text(custom).or_else(|| text(official)),
            ..SrcMark::default()
        };
        m.tag(tags.unwrap_or_default().split('|'));
        m
    }

    pub fn tag<'a>(&mut self, tags: impl IntoIterator<Item = &'a str>) {
        for t in tags {
            let t = t.trim();
            if !t.is_empty() && !self.tags.iter().any(|h| h == t) {
                self.tags.push(t.to_owned());
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == SrcMark::default()
    }
}

impl SrcUser {
    /// An administrator of the old server (`PermissionKind` 0).
    pub fn is_admin(&self) -> bool {
        self.perms.get(&0) == Some(&true)
    }

    /// Shut out on the old server (`PermissionKind` 2).
    pub fn is_disabled(&self) -> bool {
        self.perms.get(&2) == Some(&true)
    }

    /// Something keeps this person from a part of the old server.
    pub fn is_limited(&self) -> bool {
        self.rights.unknown
            || self.perms.get(&16) == Some(&false)
            || !self.blocked_folders.is_empty()
            || self.max_rating.is_some()
            || self.rating_label.is_some()
            || !self.block_unrated.is_empty()
            || !self.rights.blocked_tags.is_empty()
            || !self.rights.allowed_tags.is_empty()
            || !self.rights.excluded.is_empty()
            || !self.rights.closed.is_empty()
    }
}

/// A group of `BlockUnratedItems` the engine has: by its name, or by its number in the database.
pub(crate) fn unrated_group(t: &str) -> Option<UnratedItem> {
    let all = UnratedItem::ALL;
    let number = || all.get(t.parse::<usize>().ok()?).copied();
    UnratedItem::from_name(t).or_else(number)
}

/// Emby also has games, which are nowhere here.
pub(crate) fn knows_unrated(t: &str) -> bool {
    unrated_group(t).is_some() || t.eq_ignore_ascii_case("Game")
}

/// What a row of the old server is as a file here, by the last part of its type. `None`: a folder, a
/// person or another row that stands for no file.
pub(crate) fn file_kind(type_name: &str) -> Option<ItemKind> {
    Some(match type_name.rsplit('.').next().unwrap_or_default() {
        "Movie" => ItemKind::Movie,
        "Episode" => ItemKind::Episode,
        "Audio" => ItemKind::Track,
        "AudioBook" => ItemKind::AudioBook,
        "Book" => ItemKind::Book,
        "Photo" => ItemKind::Photo,
        "Series" | "Season" | "BoxSet" | "Playlist" | "MusicAlbum" | "MusicArtist"
        | "PhotoAlbum" | "Person" | "Genre" | "MusicGenre" | "Studio" | "Year" | "UserView"
        | "Channel" | "LiveTvChannel" | "LiveTvProgram" => return None,
        t if t.ends_with("Folder") => return None,
        // Home videos, music videos, trailers and what a newer server may add.
        _ => ItemKind::Video,
    })
}

/// The group of `BlockUnratedItems` Jellyfin puts a row into, by the last part of its type
/// (`GetBlockUnratedType`, the same from 10.7 to 12.4; its databases store it as `UnratedType`).
pub(crate) fn group_of(type_name: &str) -> UnratedItem {
    match type_name.rsplit('.').next().unwrap_or_default() {
        "Movie" | "BoxSet" => UnratedItem::Movie,
        "Trailer" => UnratedItem::Trailer,
        "Series" | "Season" | "Episode" => UnratedItem::Series,
        "Audio" | "MusicAlbum" | "MusicArtist" | "MusicVideo" => UnratedItem::Music,
        "Book" | "AudioBook" => UnratedItem::Book,
        _ => UnratedItem::Other,
    }
}

/// Tags on something that is no title but has titles in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SrcFolderTags {
    /// The library it is, or lies in.
    pub library: Option<Id>,
    /// Everything below this folder has the tags; `None`: everything in the library.
    pub path: Option<String>,
    /// An album or an artist: it is full. Whatever comes into any other folder has the tags as well.
    pub album: bool,
    pub tags: Vec<String>,
}

impl SrcDb {
    /// A row that may stand for a folder: keeps its tags. `top`: the folder its library names.
    pub(crate) fn folder_row(
        &mut self,
        type_name: &str,
        id: Id,
        top: Option<Id>,
        path: Option<&str>,
        tags: &[String],
    ) {
        let ty = type_name.rsplit('.').next().unwrap_or_default();
        let album = matches!(ty, "MusicAlbum" | "MusicArtist" | "PhotoAlbum");
        if tags.is_empty() || !album && !ty.ends_with("Folder") {
            return;
        }
        let whole = ty == "CollectionFolder";
        if !whole && path.is_none() {
            return;
        }
        self.folder_tags.push(SrcFolderTags {
            library: if whole { Some(id) } else { top.or(Some(id)) },
            path: path.filter(|_| !whole).map(str::to_owned),
            album,
            tags: tags.to_vec(),
        });
    }

    /// Once every library is known: which one each tagged folder lies in.
    pub(crate) fn settle_folders(&mut self) {
        let mut all = std::mem::take(&mut self.folder_tags);
        for f in &mut all {
            let named = |l: Id| {
                let known = self.folders.contains_key(&l).then_some(l);
                known.or_else(|| self.physical_folders.get(&l).copied())
            };
            f.library = f.library.and_then(named).or_else(|| {
                let path = crate::libraries::parts(f.path.as_deref()?);
                let around = |r: &String| path.starts_with(&crate::libraries::parts(r));
                let l = self.libraries.iter().find(|l| l.roots.iter().any(around));
                l.map(|l| l.id)
            });
        }
        self.folder_tags = all;
    }
}

/// A file the old server knew that is no [`SrcItem`]: music, photos, books, home videos, extras and
/// further versions of a film. The import does not bring them over, but they say whose they were.
#[derive(Debug, Clone)]
pub struct SrcFile {
    /// The row's own id, when it has one: [`SrcDb::seen_by`] names it.
    pub id: Option<Id>,
    pub path: String,
    pub kind: ItemKind,
    /// What "hide while unrated" counts it as there.
    pub group: UnratedItem,
    pub top_parent: Option<Id>,
    pub parent: Option<Id>,
    /// The film or episode it is another version or an extra of.
    pub of: Option<Id>,
    pub mark: SrcMark,
}

#[derive(Debug, Clone)]
pub struct SrcItem {
    pub id: Id,
    pub kind: SrcKind,
    pub name: String,
    pub year: Option<i32>,
    pub path: Option<String>,
    pub created_ms: Option<i64>,
    pub index: Option<i32>,
    pub parent_index: Option<i32>,
    pub series_id: Option<Id>,
    pub parent_id: Option<Id>,
    /// `BaseItems.TopParentId`: the collection folder (library) the item lives in, when Jellyfin stores it.
    pub top_parent: Option<Id>,
    pub providers: Vec<(Provider, String)>,
}

/// One user's state of one item, all `UserData` rows of the pair already folded.
#[derive(Debug, Clone, PartialEq)]
pub struct SrcData {
    pub user: Id,
    pub item: Id,
    pub played: bool,
    pub play_count: u32,
    pub position_ms: i64,
    pub favourite: bool,
    pub last_played_ms: Option<i64>,
    pub rating: Option<f64>,
}

/// The old server's video conversion settings (Jellyfin `encoding.xml`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SrcEncoding {
    /// An explicit `EnableTranscoding`, when the server has one.
    pub transcoding: Option<bool>,
    /// `HardwareAccelerationType` (`vaapi`, `qsv`, `nvenc`, `none` ...).
    pub hw_accel: Option<String>,
}

impl SrcEncoding {
    pub fn is_known(&self) -> bool {
        self.transcoding.is_some() || self.hw_accel.is_some()
    }

    /// The old server converts video: Jellyfin converts in software by default (`none` is software,
    /// not off), so only an explicit off says it does not.
    pub fn is_on(&self) -> bool {
        self.transcoding.unwrap_or(true)
    }

    /// The acceleration in use, `None` for `none` or nothing.
    pub fn hardware(&self) -> Option<&str> {
        self.hw_accel
            .as_deref()
            .filter(|h| !h.eq_ignore_ascii_case("none"))
    }
}

/// One library of the old server as its admin set it up: the text is the source's, so every path in
/// here is untrusted until `libraries.rs` has found and checked the folder on this host.
#[derive(Debug, Clone, PartialEq)]
pub struct SrcLibrary {
    /// The id that people's folder rights name.
    pub id: Id,
    pub name: String,
    pub kind: LibraryKind,
    /// Folders as the old server saw them (its own mounts, maybe `D:\Filme`).
    pub roots: Vec<String>,
    /// Metadata language and country of its own; `None` = the server's, or not known.
    pub language: Option<String>,
    pub country: Option<String>,
    /// `false`: switched off in the source.
    pub enabled: bool,
    pub options: SrcLibraryOptions,
    /// `false`: the source could not say whether it was switched off, nor its language.
    pub settings_known: bool,
}

/// The library switches the engine has too; `None` = the source does not say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SrcLibraryOptions {
    pub watch: Option<bool>,
    pub trickplay: Option<bool>,
    pub chapter_images: Option<bool>,
    pub nfo_write: Option<bool>,
}

/// The kind behind Jellyfin's and Emby's `CollectionType`. `None`: not a media library (collections,
/// playlists, Live TV, trailers).
pub(crate) fn library_kind(collection_type: Option<&str>) -> Option<LibraryKind> {
    let t = collection_type.unwrap_or_default().trim().to_lowercase();
    Some(match t.as_str() {
        "" | "mixed" | "unknown" | "folders" => LibraryKind::Mixed,
        "movies" => LibraryKind::Movies,
        "tvshows" => LibraryKind::Shows,
        "music" => LibraryKind::Music,
        "musicvideos" => LibraryKind::Videos,
        "homevideos" | "photos" => LibraryKind::Photos,
        "books" | "audiobooks" => LibraryKind::Books,
        _ => return None,
    })
}

#[derive(Debug, Clone, Default)]
pub struct SrcDb {
    /// The libraries as they were set up (names, kinds, folders, language).
    pub libraries: Vec<SrcLibrary>,
    /// Metadata language and country of the old server.
    pub language: Option<String>,
    pub country: Option<String>,
    /// Which server this is, in its own words; ids alone are not unique between servers.
    pub server_id: Option<String>,
    /// This server may go on under that id: its data folder was read, so its sign-ins come along.
    pub carries_id: bool,
    /// What is written by hand on films and series.
    pub own: Vec<(Id, engine_domain::MetaPatch)>,
    /// How each person watches, as their settings here (`habits.rs`).
    pub habits: std::collections::HashMap<Id, serde_json::Map<String, serde_json::Value>>,
    pub sign_ins: Vec<SrcSignIn>,
    pub keys: Vec<SrcKey>,
    /// People's ids are unique in the world (Jellyfin and Emby), not a number of this server (Plex).
    pub unique_ids: bool,
    /// It runs and can say whether a password is right, so people go on with the one they have.
    pub answers_sign_in: bool,
    /// Why libraries or languages are not fully known, for the library preview only.
    pub library_note: Option<String>,
    /// The old server's video conversion settings, when the reader could read them.
    pub encoding: Option<SrcEncoding>,
    pub users: Vec<SrcUser>,
    pub items: Vec<SrcItem>,
    /// Every other file, see [`SrcFile`].
    pub files: Vec<SrcFile>,
    /// A title that is another version of a second one: the server only shows that second one, so what
    /// hides it hides both.
    pub versions: HashMap<Id, Id>,
    /// Ratings and tags of `items`; a title without either is not in here.
    pub marks: HashMap<Id, SrcMark>,
    /// Tags on libraries, folders and albums: they count for everything in them.
    pub folder_tags: Vec<SrcFolderTags>,
    /// What the server itself showed to people with a limit: ids of `items`, `files` and
    /// `collections`. It decides before anything worked out from ratings and tags. Somebody who is
    /// not in here was not asked for.
    pub seen_by: HashMap<Id, HashSet<Id>>,
    /// `items` and `files` are all the old server knew, so a file that is in neither came later.
    /// `false` (the default): nobody knows, and nothing counts as new.
    pub complete: bool,
    /// The marks carry the server's own score, so a rating without one is unrated there.
    pub scored: bool,
    /// Libraries whose titles or files were not all listed although the rest is `complete`.
    pub unlisted: HashSet<Id>,
    pub data: Vec<SrcData>,
    /// Collection folder id -> name (libraries).
    pub folders: HashMap<Id, String>,
    /// Physical media folder item (what `TopParentId` points at) -> collection folder, from the
    /// collection folder's `Data.PhysicalFolderIds`.
    pub physical_folders: HashMap<Id, Id>,
    /// Rows of types the engine does not import (music, collections, people ...), by type.
    pub skipped_types: BTreeMap<String, u64>,
    pub skipped_data_rows: u64,
    /// Collections (Jellyfin BoxSets): name plus member item ids, by content.
    pub collections: Vec<SrcCollection>,
    /// An empty collection may hold titles: nobody was asked who may see everything.
    pub unsure_collections: bool,
    /// Playlists, imported into the engine's own playlists.
    pub playlists: Vec<SrcPlaylist>,
    /// Those of `playlists` that somebody beside the owner could see.
    pub shared_playlists: HashSet<Id>,
    /// Those everybody could see for certain. Only their names may be said to somebody else.
    pub public_playlists: HashSet<Id>,
    /// Music tracks that audio playlists point at (only those are read).
    pub tracks: Vec<SrcTrack>,
    /// Artists, albums and tracks a person marked (favourite, played, resume point); only those are read.
    pub music: Vec<SrcMusic>,
    /// The state rows of `music`, already folded per person and item.
    pub music_data: Vec<SrcData>,
    /// Match by file path before provider ids (Plex: its own guids are private, the disk is shared).
    pub path_first: bool,
    /// Lists the server ended before the number of rows it gave itself: something may be missing.
    pub short_lists: u32,
    /// Things a reader wants the admin to know (a home user it could not reach ...). Never carries tokens.
    pub notes: Vec<String>,
}

/// A user's playlist: name plus member item ids in playlist order.
#[derive(Debug, Clone)]
pub struct SrcPlaylist {
    pub id: Id,
    pub name: String,
    /// The source user who owns it (`None` = unknown: the importing server's first admin gets it).
    pub owner: Option<Id>,
    pub members: Vec<Id>,
    /// A playlist of music tracks (members are in `SrcDb::tracks`).
    pub audio: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicKind {
    Artist,
    Album,
    Track,
}

/// An artist, album or track that carries a person's state, with what is needed to find it again in the engine.
#[derive(Debug, Clone)]
pub struct SrcMusic {
    pub id: Id,
    pub kind: MusicKind,
    /// Artist name, album title or track title.
    pub name: String,
    /// The track's file (albums and artists: their folder, not used for matching).
    pub path: Option<String>,
    /// A track's album title.
    pub album: Option<String>,
    /// An album's artist (first album artist).
    pub artist: Option<String>,
}

impl SrcMusic {
    /// The track as the playlist matcher reads it.
    pub fn as_track(&self) -> SrcTrack {
        SrcTrack {
            id: self.id,
            title: self.name.clone(),
            album: self.album.clone(),
            path: self.path.clone(),
        }
    }
}

/// A music track named by an audio playlist: what is needed to find it again in the engine.
#[derive(Debug, Clone)]
pub struct SrcTrack {
    pub id: Id,
    pub title: String,
    pub album: Option<String>,
    pub path: Option<String>,
}

/// A user-made group of movies or series (Jellyfin BoxSet, Plex/Emby collection).
#[derive(Debug, Clone)]
pub struct SrcCollection {
    pub id: Id,
    pub name: String,
    /// Source item ids of the members, in the source's order.
    pub members: Vec<Id>,
    /// Its own rating and tags: they may hide the group itself.
    pub mark: SrcMark,
}
