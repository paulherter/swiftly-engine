//! What the engine remembers about the picture and the text it filled into a library artist from
//! the open sources (Wikimedia Commons, Wikipedia): who made the picture, under which licence,
//! and where the text comes from. Both licences ask for this credit, so it is kept with the data.
//! Pure: the store is the settings table, one key per artist.

use serde::{Deserialize, Serialize};

use crate::Id;

/// The settings key of an artist's profile state.
pub fn profile_key(artist: Id) -> String {
    format!("artist.profile.{artist}")
}

/// Who made a filled-in picture and under which licence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PictureCredit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Short licence name as Commons gives it (`CC BY-SA 4.0`, `Public domain`).
    pub license: String,
    /// The file's page on Wikimedia Commons.
    pub source_url: String,
    /// The tag of the stored picture; the credit only counts while the picture still has it.
    pub tag: String,
}

/// Where a filled-in text comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewCredit {
    pub name: String,
    pub url: String,
    pub license: String,
    /// The text as stored; the credit only counts while the overview still is exactly this (a
    /// hand edit or an NFO file replaces the text and with it the credit).
    pub text: String,
}

fn is_never(at: &i64) -> bool {
    *at == 0
}

/// One artist's state in the profile pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistProfileState {
    /// Unix ms of the last look; a look without a find is repeated after a day.
    #[serde(default)]
    pub at: i64,
    /// A picture was filled once: an empty place is never filled again, so a picture the owner removed
    /// stays removed. The one that was filled is looked at again, see `picture_at`.
    #[serde(default)]
    pub picture_done: bool,
    #[serde(default)]
    pub overview_done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<PictureCredit>,
    /// Unix ms somebody last looked whether there is a newer picture than the filled one; 0 is never.
    #[serde(default, skip_serializing_if = "is_never")]
    pub picture_at: i64,
    /// The artist's Wikidata id, once it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wikidata: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<OverviewCredit>,
}
