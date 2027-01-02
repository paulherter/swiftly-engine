// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Wire forms of the music routes (`/swiftly/v1/music/*`, CLIENT-CONTRACT.md section 8). The
//! server serialises them and a client (Swiftly Music) reads them with the same types. Every
//! list and optional field has a `serde(default)` so an older client reads a newer answer and a
//! newer client an older one (CLIENT-CONTRACT.md section 11).

use serde::{Deserialize, Serialize};

use super::Id;
use super::play::{PlayMethod, Reason};

/// A picture of an item: load it from `GET /images/{itemId}/primary?tag=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cover {
    pub item_id: Id,
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blurhash: Option<String>,
    /// Dominant colour `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ref {
    pub id: Id,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistCard {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub sort_name: String,
    #[serde(default)]
    pub album_count: u32,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Cover>,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub added_at: i64,
    /// MusicBrainz artist id from the file tags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
}

/// What an album is. The files do not say it, so [`AlbumKind::of`] decides by the title, the number of
/// songs and the length, with the rule of Swiftly Music.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlbumKind {
    Ep,
    Single,
    #[default]
    #[serde(other)]
    Album,
}

impl AlbumKind {
    /// "… - Single", "(EP)" and the like in the title say it; else one song is a single, two to six
    /// songs under 30 minutes are an EP. `tracks` 0 = not known.
    pub fn of(title: &str, tracks: u32, duration_ms: Option<i64>) -> AlbumKind {
        let title = title.trim().to_lowercase();
        let says = |word: &str| {
            [
                format!(" - {word}"),
                format!(" \u{2013} {word}"),
                format!("({word})"),
                format!("[{word}]"),
            ]
            .iter()
            .any(|end| title.ends_with(end.as_str()))
        };
        if says("single") {
            return AlbumKind::Single;
        }
        if says("ep") {
            return AlbumKind::Ep;
        }
        match (tracks, duration_ms) {
            (1, _) => AlbumKind::Single,
            (2..=6, Some(ms)) if ms > 0 && ms < 30 * 60_000 => AlbumKind::Ep,
            _ => AlbumKind::Album,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumCard {
    pub id: Id,
    pub title: String,
    #[serde(default)]
    pub sort_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<Ref>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Cover>,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub added_at: i64,
    /// MusicBrainz release group id from the file tags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
    /// Album, EP or single; absent from an older engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<AlbumKind>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackRow {
    pub id: Id,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<Ref>,
    /// The artist of the track: the file's own artist tag as written ("A feat. B"), else the album
    /// artist. The id opens the first person it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<Ref>,
    /// Every person the artist tag names, the first one first ("A feat. B" is two). Each id opens
    /// `GET /music/artists/{id}`, also a guest without an album of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<Ref>,
    /// The album artist (what the library files the album under).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<Ref>,
    #[serde(default)]
    pub disc_number: u32,
    #[serde(default)]
    pub track_number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Cover>,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub play_count: u32,
    /// Whether `GET /music/tracks/{id}/lyrics` has lines: a sidecar or embedded lyrics the scan saw.
    #[serde(default)]
    pub has_lyrics: bool,
    /// ReplayGain of the track in dB relative to -18 LUFS; from the file tags, else measured at night; absent
    /// until there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    /// What the file is (detail and album calls; absent in a bare list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<AudioFormat>,
}

/// The file behind a track and what browsers make of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFormat {
    pub file_id: Id,
    #[serde(default)]
    pub container: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
    #[serde(default)]
    pub lossless: bool,
    #[serde(default)]
    pub size_bytes: u64,
    /// `all`: every current browser plays it; `limited`: only some do (Safari for ALAC ...);
    /// `none`: no browser does. The plan answers for the browser that asks.
    #[serde(default)]
    pub browser_support: BrowserSupport,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserSupport {
    All,
    Limited,
    #[default]
    #[serde(other)]
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortOption {
    pub id: String,
    pub label: String,
}

/// One page of a list. `sorts` is every sort the list offers, with its label in the asker's language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicPage<T> {
    #[serde(default = "Vec::new")]
    pub items: Vec<T>,
    #[serde(default)]
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// The sort that was applied.
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub sorts: Vec<SortOption>,
}

/// `PUT` and `DELETE /music/artists/{id}/follow`: whether the person follows the artist now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowState {
    pub following: bool,
}

/// `GET /music`: who has music, and how much.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicSummary {
    /// The person can see at least one music library: the web shows its Music tab on this.
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub libraries: Vec<Ref>,
    #[serde(default)]
    pub artist_count: u64,
    #[serde(default)]
    pub album_count: u64,
    #[serde(default)]
    pub track_count: u64,
}

/// The source of an artist text the engine filled in (Wikipedia, CC BY-SA 4.0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverviewSource {
    pub name: String,
    pub url: String,
    pub license: String,
}

/// The credit of an artist picture the engine filled in (Wikimedia Commons).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PictureCredit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub license: String,
    pub source_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistDetail {
    pub artist: ArtistCard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    /// Where the overview text comes from, when the engine filled it from an open source. Show it
    /// next to the text (the licence asks for it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview_source: Option<OverviewSource>,
    /// Who made the artist's picture and under which licence, when the engine filled it from an
    /// open source. Show it with the picture (the licence asks for it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_credit: Option<PictureCredit>,
    #[serde(default)]
    pub genres: Vec<String>,
    /// Albums, newest year first.
    #[serde(default)]
    pub albums: Vec<AlbumCard>,
    #[serde(default)]
    pub total_duration_ms: i64,
    /// Up to 10 tracks of the artist the person played, most played first.
    #[serde(default)]
    pub top_tracks: Vec<TrackRow>,
    /// All tracks of the artist (as `GET /music/tracks?artistId=` counts them).
    #[serde(default)]
    pub track_count: u64,
}

/// `GET /music/artists/{id}/related`: what stands below the albums of an artist's page. A route of
/// its own, so a big library never holds up the page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistRelated {
    /// Up to 20 artists of the library like this one, best first.
    #[serde(default)]
    pub similar: Vec<ArtistCard>,
    /// Up to 50 albums of others on which a song names the artist, newest year first.
    #[serde(default)]
    pub appears_on: Vec<AlbumCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Disc {
    pub number: u32,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumDetail {
    pub album: AlbumCard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    /// Disc and track order, the way the album reads.
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
    #[serde(default)]
    pub discs: Vec<Disc>,
    #[serde(default)]
    pub disc_count: u32,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub total_duration_ms: i64,
    #[serde(default)]
    pub lossless: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackDetail {
    pub track: TrackRow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<AlbumCard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<ArtistCard>,
    #[serde(default)]
    pub genres: Vec<String>,
}

/// One line of a song text; `startMs` only when the text is synced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lyrics {
    pub track_id: Id,
    /// True when the text carries time stamps: then every line has `startMs`, in time order.
    #[serde(default)]
    pub synced: bool,
    /// Empty when the track has no lyrics (still `200`: "no lyrics" is an answer, not an error).
    #[serde(default)]
    pub lines: Vec<LyricLine>,
}

/// `GET /music/search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchFound {
    #[serde(default)]
    pub artists: Vec<ArtistCard>,
    #[serde(default)]
    pub albums: Vec<AlbumCard>,
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
    /// The person's own audio playlists whose name contains the text.
    #[serde(default)]
    pub playlists: Vec<PlaylistCard>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    /// The whole queue again.
    All,
    /// The current track again.
    One,
    #[default]
    #[serde(other)]
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueView {
    #[serde(default)]
    pub track_ids: Vec<Id>,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub position_ms: i64,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: Repeat,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_track_id: Option<Id>,
    /// The tracks, in queue order (a track appears once per place it holds).
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
}

/// `GET /music/radio` and `GET /music/mixes/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Radio {
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
}

/// Which kind of mix. A kind this client does not know reads as `unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixKind {
    Favourites,
    Rediscover,
    New,
    Genre,
    Artist,
    Decade,
    /// "Wochen-Tipps".
    Weekly,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixCard {
    pub id: String,
    pub kind: MixKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    /// First year of a decade mix (1990).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decade: Option<i32>,
    #[serde(default)]
    pub track_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Cover>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mixes {
    #[serde(default)]
    pub mixes: Vec<MixCard>,
}

/// The audio play plan: music is never converted, so it is Direct Play or "needs another player".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlan {
    pub track_id: Id,
    pub play_session_id: String,
    pub file_id: Id,
    /// `direct_play` or `needs_player`.
    pub method: PlayMethod,
    /// The one answer the web acts on: false means do not start a `<audio>` on `url`.
    #[serde(default)]
    pub can_play_in_browser: bool,
    #[serde(default)]
    pub reasons: Vec<Reason>,
    /// Signed, short-lived, no token inside. Absent when the browser cannot play the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub expires_at: i64,
    /// The URL answers `Range` requests (seeking inside a track).
    #[serde(default)]
    pub supports_range: bool,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub container: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(default)]
    pub lossless: bool,
    /// ReplayGain in dB relative to -18 LUFS (the track gain): from the file tags, else measured at night; absent
    /// until there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub start_ms: i64,
    /// The request sent no capabilities: a common browser profile was used.
    #[serde(default)]
    pub assumed_capabilities: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_id: Option<String>,
    /// A sentence for the person when the browser cannot play the file (English; the web may
    /// translate by `messageKey`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
}

/// An audio playlist of the person, as a card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistCard {
    pub id: Id,
    pub name: String,
    /// Tracks the person sees right now.
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub duration_ms: i64,
    /// The cover of the first track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Cover>,
    #[serde(default)]
    pub updated_at: i64,
}

/// `GET /music/playlists`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistList {
    #[serde(default)]
    pub playlists: Vec<PlaylistCard>,
}

/// `GET /music/playlists/{id}`: `tracks[i]` is the place `entryIds[i]` names; the entry id is what
/// `POST /playlists/{id}/items/remove` and `.../items/{entry}/move` take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistDetail {
    pub playlist: PlaylistCard,
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
    #[serde(default)]
    pub entry_ids: Vec<Id>,
    /// There is more: ask again with `after` = this. `playlist` always speaks of the whole list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after: Option<Id>,
    /// Songs of it came from a file: `GET /playlists/{id}/missing` has something to say. Left out otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
}

/// The favourite tracks of the home bundle: the first rows and how many there are in all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FavouriteTracks {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub tracks: Vec<TrackRow>,
}

/// `GET /music/home`: every rail of the start page in one answer. Every key is always present.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicHome {
    pub summary: MusicSummary,
    /// Albums of the newest played tracks, one per album.
    #[serde(default)]
    pub recently_heard: Vec<AlbumCard>,
    /// The same order, only albums with at least half their tracks played; may be empty.
    #[serde(default)]
    pub recently_played: Vec<AlbumCard>,
    /// Newest in the library first.
    #[serde(default)]
    pub added: Vec<AlbumCard>,
    /// By play count, most played first.
    #[serde(default)]
    pub frequent: Vec<AlbumCard>,
    #[serde(default)]
    pub random: Vec<AlbumCard>,
    #[serde(default)]
    pub playlists: Vec<PlaylistCard>,
    #[serde(default)]
    pub favourites: FavouriteTracks,
    #[serde(default)]
    pub genres: Vec<String>,
    /// Today's mixes (as `GET /music/mixes`); empty when there are none.
    #[serde(default)]
    pub mixes: Vec<MixCard>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    /// Reads the JSON with `T` and writes it again: nothing is lost or invented.
    fn round<T: Serialize + for<'de> Deserialize<'de>>(v: Value) -> T {
        let t: T = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&t).unwrap(), v);
        t
    }

    fn cover() -> Value {
        json!({"itemId": A, "tag": "t1", "blurhash": "LEHV6n", "color": "#aabbcc"})
    }

    fn track() -> Value {
        json!({"id": A, "title": "Opener", "album": {"id": B, "name": "First"},
            "artist": {"id": B, "name": "Alpha"}, "albumArtist": {"id": B, "name": "Alpha"},
            "discNumber": 1, "trackNumber": 2, "year": 2001, "durationMs": 200000,
            "cover": cover(), "isFavorite": true, "played": true, "playCount": 3,
            "hasLyrics": false,
            "format": {"fileId": B, "container": "mp3", "codec": "mp3", "bitrateKbps": 320,
                "sampleRateHz": 44100, "channels": 2, "bitDepth": 16, "lossless": false,
                "sizeBytes": 2000, "browserSupport": "all"}})
    }

    #[test]
    fn an_album_an_ep_or_a_single() {
        use AlbumKind::{Album, Ep, Single};
        let min = |m: i64| Some(m * 60_000);
        for (title, tracks, ms, want) in [
            ("A", 1, None, Single),
            ("A - Single", 3, min(9), Single),
            ("A \u{2013} single ", 3, min(9), Single),
            ("A (Single)", 2, None, Single),
            ("B", 4, min(15), Ep),
            ("B", 6, min(31), Album),
            ("B", 7, min(15), Album),
            ("B", 12, min(45), Album),
            ("B [EP]", 8, min(40), Ep),
            // Nothing known, or only the number of songs: an album.
            ("B", 0, None, Album),
            ("B", 4, None, Album),
            ("B", 4, Some(0), Album),
            ("Deep", 12, min(45), Album),
        ] {
            assert_eq!(AlbumKind::of(title, tracks, ms), want, "{title} {tracks}");
        }
        assert_eq!(serde_json::to_value(Ep).unwrap(), json!("ep"));
        // A kind of a later version reads as an album.
        assert_eq!(
            serde_json::from_value::<AlbumKind>(json!("mixtape")).unwrap(),
            Album
        );
    }

    fn album() -> Value {
        json!({"id": B, "title": "First", "sortTitle": "first", "artist": {"id": A, "name": "Alpha"},
            "year": 2001, "trackCount": 3, "durationMs": 350000, "cover": cover(),
            "isFavorite": false, "addedAt": 1764950000000_i64, "mbid": "aaaaaaaa-1111-1111-1111-111111111111", "kind": "ep"})
    }

    fn artist() -> Value {
        json!({"id": A, "name": "Alpha", "sortName": "alpha", "albumCount": 2, "trackCount": 5,
            "cover": cover(), "isFavorite": true, "addedAt": 5, "mbid": "11111111-1111-1111-1111-111111111111"})
    }

    fn playlist() -> Value {
        json!({"id": A, "name": "Road", "trackCount": 31, "durationMs": 7311000,
            "cover": cover(), "updatedAt": 1764950000000_i64})
    }

    #[test]
    fn the_cards_and_rows_round_trip() {
        round::<ArtistCard>(artist());
        round::<AlbumCard>(album());
        round::<TrackRow>(track());
        round::<PlaylistCard>(playlist());
    }

    #[test]
    fn the_pages_and_details_round_trip() {
        round::<MusicPage<TrackRow>>(json!({"items": [track()], "total": 1, "nextCursor": "o1",
            "sort": "alpha", "sorts": [{"id": "alpha", "label": "A to Z"}]}));
        round::<MusicSummary>(
            json!({"available": true, "libraries": [{"id": A, "name": "Music"}],
            "artistCount": 2, "albumCount": 3, "trackCount": 5}),
        );
        round::<ArtistDetail>(
            json!({"artist": artist(), "overview": "x", "genres": ["Rock"],
            "overviewSource": {"name": "Wikipedia", "url": "https://en.wikipedia.org/wiki/X", "license": "CC BY-SA 4.0"},
            "pictureCredit": {"author": "A. Photographer", "license": "CC BY 2.0", "sourceUrl": "https://commons.wikimedia.org/wiki/File:X.jpg"},
            "albums": [album()], "totalDurationMs": 350000, "topTracks": [track()], "trackCount": 5}),
        );
        round::<AlbumDetail>(json!({"album": album(), "genres": [], "tracks": [track()],
            "discs": [{"number": 1, "trackCount": 1, "durationMs": 200000}], "discCount": 1,
            "trackCount": 1, "totalDurationMs": 200000, "lossless": false}));
        round::<TrackDetail>(
            json!({"track": track(), "album": album(), "artist": artist(), "genres": ["Rock"]}),
        );
        round::<Lyrics>(
            json!({"trackId": A, "synced": true, "lines": [{"startMs": 10, "text": "la"}]}),
        );
        round::<SearchFound>(
            json!({"artists": [artist()], "albums": [album()], "tracks": [track()],
            "playlists": [playlist()]}),
        );
    }

    #[test]
    fn the_queue_the_mixes_the_plan_and_the_playlists_round_trip() {
        round::<QueueView>(
            json!({"trackIds": [A], "index": 0, "positionMs": 5, "shuffle": false,
            "repeat": "all", "updatedAt": 9, "currentTrackId": A, "tracks": [track()]}),
        );
        round::<Radio>(json!({"tracks": [track()]}));
        round::<Mixes>(
            json!({"mixes": [{"id": "genre-rock", "kind": "genre", "genre": "Rock",
            "trackCount": 20, "cover": cover()}]}),
        );
        round::<AudioPlan>(json!({"trackId": A, "playSessionId": "s", "fileId": B,
            "method": "direct_play", "canPlayInBrowser": true, "reasons": [],
            "url": "/swiftly/v1/play/s/file?sig=x", "expiresAt": 9, "supportsRange": true,
            "mime": "audio/mpeg", "container": "mp3", "codec": "mp3", "bitrateKbps": 320,
            "lossless": false, "sizeBytes": 2000, "startMs": 0, "assumedCapabilities": true}));
        round::<PlaylistList>(json!({"playlists": [playlist()]}));
        round::<PlaylistDetail>(
            json!({"playlist": playlist(), "tracks": [track()], "entryIds": [B]}),
        );
        round::<PlaylistDetail>(
            json!({"playlist": playlist(), "tracks": [track()], "entryIds": [B], "nextAfter": B, "imported": true}),
        );
    }

    #[test]
    fn the_home_bundle_round_trips_and_reads_with_missing_keys() {
        let home = json!({
            "summary": {"available": true, "libraries": [{"id": A, "name": "Music"}],
                "artistCount": 1, "albumCount": 1, "trackCount": 1},
            "recentlyHeard": [album()], "recentlyPlayed": [], "added": [album()],
            "frequent": [], "random": [album()], "playlists": [playlist()],
            "favourites": {"total": 412, "tracks": [track()]},
            "genres": ["Rock"],
            "mixes": [{"id": "new", "kind": "new", "trackCount": 20}]});
        round::<MusicHome>(home);
        // An older server leaves keys out: they read as empty, not as an error.
        let h: MusicHome = serde_json::from_value(json!({"summary": {}})).unwrap();
        assert!(h.recently_heard.is_empty() && h.favourites.tracks.is_empty());
    }

    #[test]
    fn an_unknown_mix_kind_or_repeat_or_support_reads_as_its_fallback() {
        let m: MixCard =
            serde_json::from_value(json!({"id": "x", "kind": "from_the_future"})).unwrap();
        assert_eq!(m.kind, MixKind::Unknown);
        let q: QueueView = serde_json::from_value(json!({"repeat": "shuffle_all"})).unwrap();
        assert_eq!(q.repeat, Repeat::Off);
        let f: BrowserSupport = serde_json::from_value(json!("partial")).unwrap();
        assert_eq!(f, BrowserSupport::None);
    }
}
