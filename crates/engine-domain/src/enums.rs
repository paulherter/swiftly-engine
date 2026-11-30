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
    }
}

text_enum! {
    /// `file.kind`.
    FileKind {
        Video => "video",
        Audio => "audio",
        Subtitle => "subtitle",
        Image => "image",
        Nfo => "nfo",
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
    /// Series, season, album, artist and collection items contain other items.
    pub const fn is_container(self) -> bool {
        matches!(
            self,
            ItemKind::Series
                | ItemKind::Season
                | ItemKind::Album
                | ItemKind::Artist
                | ItemKind::Collection
        )
    }
}
