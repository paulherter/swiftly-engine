//! Pure file and folder name parser for the media library scanner.
//!
//! No I/O. Every function takes names and returns plain data. Rules run in a
//! strict order, strict first and optimistic last, and every result carries
//! the [`Confidence`] of the rule family that matched.

mod artists;
mod episode;
mod ext;
mod external;
mod extras;
mod format;
mod ids;
mod music;
mod render;
mod season;
mod text;
mod title;
mod video;

pub use artists::{artist_key, primary_artist, split_artist_names};
pub use ext::extension_kind;
pub use external::{external_file, language_tag, same_language};
pub use extras::{classify_extra, dir_is_extras, is_ignored_path};
pub use format::{format_episode, format_movie};
pub use ids::provider_ids_in;
pub use music::{is_disc_dir, parse_music};
pub use season::{parse_season_dir, parse_season_dir_in};
pub use text::{is_generic_episode_title, normalize_title};
pub use video::parse_video;

/// Version of the rule set. Bump it with every rule change so a rescan can
/// re-parse names whose rules changed (ids of known items stay stable).
pub const RULE_VERSION: u32 = 1;

/// A path relative to the library root, always with `/` separators.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct RelPath(String);

impl RelPath {
    /// Builds a relative path: empty and `.` components are dropped.
    pub fn new(s: impl AsRef<str>) -> Self {
        let parts: Vec<&str> = s
            .as_ref()
            .split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .map(text::cap)
            .collect();
        Self(parts.join("/"))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn components(&self) -> Vec<&str> {
        if self.0.is_empty() {
            Vec::new()
        } else {
            self.0.split('/').collect()
        }
    }
    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LibraryKind {
    Movies,
    Shows,
    Music,
    /// Untyped: only strict episode rules apply unless a season folder is present.
    #[default]
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NamingContext {
    pub library: LibraryKind,
}

impl NamingContext {
    pub fn new(library: LibraryKind) -> Self {
        Self { library }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NameKind {
    Movie,
    Episode,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Confidence {
    #[default]
    Strict,
    Optimistic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Provider {
    Tmdb,
    Imdb,
    Tvdb,
    Anidb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtraKind {
    Trailer,
    ThemeVideo,
    ThemeSong,
    BehindTheScenes,
    DeletedScene,
    Interview,
    Scene,
    /// Sample files are excluded from the library by the scanner.
    Sample,
    Short,
    Featurette,
    Clip,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StubKind {
    Dvd,
    HdDvd,
    BluRay,
    Vhs,
    Tv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FileKind {
    Video,
    /// Extensions that are often not video (`.ts`, `.bin`, `.001` ...): needs a probe.
    MaybeVideo,
    DiscImage,
    /// Parts of a DVD folder (`.ifo`, `.vob`).
    DiscPart,
    DiscStub,
    Audio,
    Subtitle,
    Lyrics,
    Image,
    Nfo,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AirDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeasonKind {
    Regular,
    Specials,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonInfo {
    pub number: u32,
    pub kind: SeasonKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedName {
    pub kind: NameKind,
    pub file_kind: FileKind,
    /// Movie title, or the series title for an episode.
    pub title: String,
    pub year: Option<u16>,
    pub edition: Option<String>,
    /// Label of an alternate version in a movie folder (`1080p`, `Director's Cut`).
    pub version_label: Option<String>,
    /// Part of a multi-file movie (`cd1`, `part2`), 1-based.
    pub part: Option<u32>,
    pub is_3d: bool,
    pub extra_kind: Option<ExtraKind>,
    pub stub: Option<StubKind>,
    pub provider_ids: Vec<(Provider, String)>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub ep_end: Option<u32>,
    /// Absolute episode number (anime); the provider maps it to season/episode.
    pub abs_ep: Option<u32>,
    pub air_date: Option<AirDate>,
    pub episode_title: Option<String>,
    pub confidence: Confidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MusicName {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_year: Option<u16>,
    pub disc: Option<u32>,
    pub track: Option<u32>,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalKind {
    Subtitle,
    Audio,
    Lyrics,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalFile {
    pub kind: ExternalKind,
    /// ISO 639-1 where one exists, else the 3-letter code; lower case.
    pub lang: Option<String>,
    pub forced: bool,
    /// Hearing impaired (`sdh`, `cc`, `hi` next to a language).
    pub hi: bool,
    pub default: bool,
    pub title: Option<String>,
    pub ext: String,
}
