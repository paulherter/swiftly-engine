use std::str::FromStr;

use serde::{Deserialize, Serialize};

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// Every variant.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The database text (lower-case name).
            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok($name::$variant),)+
                    other => Err(format!(concat!("unknown ", stringify!($name), " {:?}"), other)),
                }
            }
        }
    };
}

text_enum! {
    /// `item.kind`. The database holds the lower-case name; a Rust test, not a CHECK, guards it.
    /// `Video` is a loose video from a folder (no provider match, `fp:` content key).
    #[non_exhaustive]
    ItemKind {
        Movie => "movie",
        Video => "video",
        Series => "series",
        Season => "season",
        Episode => "episode",
        Collection => "collection",
        Artist => "artist",
        Album => "album",
        Track => "track",
        Extra => "extra",
        Photo => "photo",
        PhotoAlbum => "photo_album",
        Folder => "folder",
        // An e-book or comic file (epub, pdf, mobi, azw3, cbz, cbr), one item per book.
        Book => "book",
        // A book told aloud: one folder of audio files (or one m4b) is one item with parts.
        AudioBook => "audio_book",
    }
}

text_enum! {
    /// What an extra is (a trailer, a featurette ...). Stored as the second part of the extra's
    /// `logical_key` (`extra:<type>:<parent content key>:<name>`), see [`extra_logical_key`].
    #[non_exhaustive]
    ExtraType {
        Trailer => "trailer",
        BehindTheScenes => "behind_the_scenes",
        DeletedScene => "deleted_scene",
        Featurette => "featurette",
        Interview => "interview",
        Scene => "scene",
        Short => "short",
        Clip => "clip",
        Other => "other",
    }
}

impl ExtraType {
    /// Jellyfin's `ExtraType` name.
    pub const fn jellyfin_name(self) -> &'static str {
        match self {
            ExtraType::Trailer => "Trailer",
            ExtraType::BehindTheScenes => "BehindTheScenes",
            ExtraType::DeletedScene => "DeletedScene",
            ExtraType::Featurette => "Featurette",
            ExtraType::Interview => "Interview",
            ExtraType::Scene => "Scene",
            ExtraType::Short => "Short",
            ExtraType::Clip => "Clip",
            ExtraType::Other => "Unknown",
        }
    }
}

/// `logical_key` of an extra: its type, the content key of the movie or series it belongs to and
/// the normalized file name.
pub fn extra_logical_key(kind: ExtraType, parent_content: &str, name: &str) -> String {
    format!("extra:{}:{parent_content}:{name}", kind.as_str())
}

/// The type stored in an extra's `logical_key` (`None` for a key of anything else).
pub fn extra_type_of(logical_key: &str) -> Option<ExtraType> {
    let rest = logical_key.strip_prefix("extra:")?;
    rest.split(':').next()?.parse().ok()
}

text_enum! {
    /// `file.kind`.
    FileKind {
        Video => "video",
        Audio => "audio",
        Subtitle => "subtitle",
        Image => "image",
        Nfo => "nfo",
        // An e-book or comic file (epub, pdf, mobi, azw, azw3, cbz, cbr, cb7, cbt).
        Book => "book",
        Extra => "extra",
        Other => "other",
    }
}

text_enum! {
    /// `provider_ref.provider`.
    Provider {
        Tmdb => "tmdb",
        Imdb => "imdb",
        Tvdb => "tvdb",
        MusicBrainz => "musicbrainz",
        MusicBrainzArtist => "musicbrainz_artist",
        MusicBrainzAlbum => "musicbrainz_album",
        MusicBrainzReleaseGroup => "musicbrainz_release_group",
        MusicBrainzAlbumArtist => "musicbrainz_album_artist",
        MusicBrainzTrack => "musicbrainz_track",
        MusicBrainzRecording => "musicbrainz_recording",
    }
}

text_enum! {
    /// How sure the parser was about a match (`item.confidence`).
    Confidence {
        Strict => "strict",
        Optimistic => "optimistic",
    }
}

text_enum! {
    /// Where a client is (decided from the forwarded client IP behind a trusted proxy).
    Locality {
        Local => "local",
        Remote => "remote",
    }
}

impl ItemKind {
    /// Jellyfin's `IsFolder`: it holds other items.
    pub fn is_folder(self) -> bool {
        matches!(
            self,
            ItemKind::Series
                | ItemKind::Season
                | ItemKind::Collection
                | ItemKind::Artist
                | ItemKind::Album
                | ItemKind::PhotoAlbum
                | ItemKind::Folder
        )
    }

    /// A series, season, album or artist is played when its episodes or tracks are: a played mark
    /// of its own (an older version took some over from another server) says nothing.
    /// A title that is either watched or begun: starting it again takes the mark away, as in Jellyfin.
    pub const fn watched_or_begun(self) -> bool {
        matches!(self, ItemKind::Movie | ItemKind::Episode | ItemKind::Video)
    }

    pub const fn played_by_children(self) -> bool {
        matches!(
            self,
            ItemKind::Series | ItemKind::Season | ItemKind::Album | ItemKind::Artist
        )
    }

    /// Series, season, album, artist and collection items contain other items.
    pub const fn is_container(self) -> bool {
        matches!(
            self,
            ItemKind::Series
                | ItemKind::Season
                | ItemKind::Album
                | ItemKind::PhotoAlbum
                | ItemKind::Folder
                | ItemKind::Artist
                | ItemKind::Collection
        )
    }
}
