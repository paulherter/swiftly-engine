// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Wire forms of the playback decision (ARCHITECTURE.md 2.7a): what a player can do, what the
//! server answers. Only types here; the decision logic lives behind `PlaybackDecider` in
//! `engine-core`.

use serde::{Deserialize, Serialize};

use super::Id;

/// What a player can decode and show. Lists are lower-case words (`mp4`, `h264`, `aac`, `srt`);
/// the server sorts and de-duplicates them before it hashes the profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub containers: Vec<String>,
    #[serde(default)]
    pub video_codecs: Vec<String>,
    #[serde(default)]
    pub audio_codecs: Vec<String>,
    /// Subtitle formats the player renders itself (`vtt`, `srt`, `ass`, `pgs`).
    #[serde(default)]
    pub subtitles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bitrate: Option<u64>,
    /// The screen in real pixels. Never a reason to convert: a picture that is converted anyway is made no larger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_height: Option<u32>,
    #[serde(default)]
    pub hdr: bool,
    #[serde(default)]
    pub dv: bool,
    /// The browser can run Media Source Extensions (HLS through a script).
    #[serde(default)]
    pub mse: bool,
    /// The browser decodes video in software when no hardware decoder takes the codec.
    #[serde(default)]
    pub sw_video: bool,
    /// The browser can decode audio the platform lacks (side audio in WASM).
    #[serde(default)]
    pub wasm_audio: bool,
    /// Tallest picture the browser decodes in software.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sw_height: Option<u32>,
    /// Codecs of `videoCodecs` that play only in 8 bit and 4:2:0 here. Without this list a file goes out whatever its depth is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eight_bit_codecs: Vec<String>,
    /// The sound codecs that play inside a Matroska file, where that is fewer than `audioCodecs` (Firefox plays MP3, but
    /// silently in `mkv`). Left out: all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mkv_audio_codecs: Option<Vec<String>>,
    /// The codecs that play in the pieces of a stream (fragmented MP4), where that is fewer. Left out: all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_audio_codecs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_video_codecs: Option<Vec<String>>,
}

impl Capabilities {
    /// Lower-case, sorted, without duplicates: equal profiles hash equal.
    pub fn normalised(mut self) -> Capabilities {
        for list in [
            &mut self.containers,
            &mut self.video_codecs,
            &mut self.audio_codecs,
            &mut self.subtitles,
            &mut self.eight_bit_codecs,
        ]
        .into_iter()
        .chain(&mut self.mkv_audio_codecs)
        .chain(&mut self.stream_audio_codecs)
        .chain(&mut self.stream_video_codecs)
        {
            for w in list.iter_mut() {
                *w = w.trim().to_ascii_lowercase();
            }
            list.retain(|w| !w.is_empty() && w.len() <= 32);
            list.sort();
            list.dedup();
            list.truncate(64);
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PlayMethod {
    DirectPlay,
    DirectStream,
    RemuxAudio,
    Transcode,
    /// The server cannot make this playable for the player: it needs another player.
    NeedsPlayer,
    #[serde(other)]
    Unknown,
}

/// Why the method is not Direct Play (or what made it so).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    ContainerUnsupported,
    VideoCodecUnsupported,
    AudioCodecUnsupported,
    ResolutionTooHigh,
    BitrateTooHigh,
    HdrUnsupported,
    NoTranscoder,
    /// The file needs a video conversion and the admin has turned transcoding off.
    TranscodingOff,
    /// The file needs the converter (even only to repack it) and this account may not use it.
    TranscodingNotAllowed,
    /// An audio track other than the first one is chosen: a `<video>` cannot switch tracks.
    AudioTrackSelected,
    /// The chosen text subtitle has to be pulled out of the file.
    SubtitleExtraction,
    /// The chosen subtitle is burned into the picture: a bitmap track (PGS, VobSub, DVB) the client
    /// cannot draw, a text track it cannot show, or one the client asked to have burned in.
    SubtitleBurnIn,
    /// The file has not been read yet: nothing is known about its streams.
    NotProbed,
    /// Nobody knows what the file weighs and a limit is set that such a picture usually exceeds: it
    /// is treated like one that is too heavy.
    BitrateUnknown,
    /// Dolby Vision profile 5: the picture cannot be converted without wrong colors.
    DolbyVisionUnconvertible,
    /// A cheaper way was tried and did not play there (`failed` of the request).
    PlaybackFailed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CapabilitiesId {
    pub capabilities_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrepareRequest {
    pub item_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrepareResponse {
    pub play_session_id: String,
    pub file_id: Id,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    pub item_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<Id>,
    /// A session from `/playback/prepare`; else the plan starts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_index: Option<u32>,
    /// Burn the chosen subtitle into the picture even when the client could draw it itself (a
    /// styled track a player shows badly, a TV that hides tracks). Needs a conversion; the plan
    /// says so in `subtitle` when it cannot be done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub burn_subtitle: bool,
    /// What the client's line carries, in kbit/s. At or below 10000 the plan serves the
    /// optimized version (an HLS ladder) when the file has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bitrate_kbps: Option<u32>,
    /// Only asked, nothing will be played for it: the answer is the same, and the session stays as
    /// its last real plan left it. Needs `play_session_id`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probe: bool,
    /// The client can play one list of qualities and move between them by itself (HLS): the answer names `levels` and `levelsUrl`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub levels: bool,
    /// With `levels`: nobody chose a quality. Then `maxBitrateKbps` is what the line carries and no limit, and `followLine` says
    /// whether the list is to be played.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
    /// Ways of this file the player tried and could not play: the plan goes on with the next one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<PlayMethod>,
}

/// One quality of a film a player may move to while it plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanLevel {
    /// Stays the same while the level exists; the order is that of the list behind `levelsUrl`.
    pub id: String,
    /// `original` (the file of this plan), `file` (another file of the same film), `prepared` (a copy the server made before) or
    /// `live` (converted while it plays).
    pub kind: String,
    /// "4K", "1080p", "720p".
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub bitrate_kbps: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hdr: bool,
    /// The file behind it (`original` and `file`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanFont {
    pub index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanStream {
    pub index: u32,
    /// `video`, `audio` or `subtitle`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Audio: channel count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    pub is_default: bool,
    /// The file flags this track as forced (only the lines in a foreign language). Omitted when not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_forced: bool,
    /// A subtitle track made of pictures (PGS, VobSub, DVB). It never comes as text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bitmap: bool,
    /// Subtitle tracks only: choosing this track burns it into the picture for this client, which
    /// needs a conversion of the video.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub burn_in: bool,
}

/// How the chosen subtitle reaches the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SubtitleDelivery {
    /// As text (WebVTT from `/play/{id}/subs/{index}.vtt`, or the file's own track).
    Text,
    /// A bitmap track the client draws itself from the file (Direct Play).
    Bitmap,
    /// In the picture: the stream at `url` is converted and already shows the subtitle.
    BurnedIn,
    /// It has to be burned in, but this server cannot convert video right now (transcoding is off
    /// or ffmpeg is missing): the stream plays without the subtitle. `message` says why.
    NeedsTranscode,
    /// The track cannot be shown at all (unknown format, or a sidecar picture track).
    Unsupported,
    #[serde(other)]
    Unknown,
}

/// The plan's answer for the subtitle the client chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanSubtitle {
    pub index: u32,
    pub delivery: SubtitleDelivery,
    pub bitmap: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanResponse {
    pub play_session_id: String,
    pub capabilities_id: String,
    pub method: PlayMethod,
    /// Signed, short-lived, scoped to this play session. No device token inside (SEC-41).
    pub url: String,
    pub expires_at: i64,
    pub reasons: Vec<Reason>,
    /// Stream index of the audio track the plan plays (the user's choice, else the best the client
    /// decodes). A client that asked for none passes this to the stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_index: Option<u32>,
    pub file_id: Id,
    pub container: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub start_ms: i64,
    pub streams: Vec<PlanStream>,
    /// Fonts attached to the file (MKV attachments), for a player that draws ASS itself. Served
    /// at `/play/{id}/fonts/{index}?sig=`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fonts: Vec<PlanFont>,
    /// What the plan does with the chosen subtitle. Absent when the request chose none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<PlanSubtitle>,
    /// The subtitle this person's settings start with (subtitle mode, language, what was
    /// remembered), judged for the track in `audioIndex`; the index counts like the streams of the
    /// item, files beside the video after the tracks inside it. Absent = none. The plan does not
    /// turn it on: a client that wants it asks with `subtitleIndex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_subtitle_index: Option<u32>,
    /// Text the client may show next to the reasons (only when something needs saying, e.g.
    /// `transcoding_off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `url` is the master playlist of an optimized version (HLS ladder), not the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optimized: bool,
    /// The versions of this file a player can switch between: the original and the pre-made levels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<PlanVersion>,
    /// The parts of a film that is split in files (cd1, cd2), in play order; empty for every
    /// other item. `startMs` and `fileId` of the request name the file of one part; progress is
    /// reported over the whole film (`offsetMs` of the part plus the position in it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PlanPart>,
    /// One master playlist with the original (copy remux) and the optimized levels, for a player
    /// whose own ABR switches between them. Present when the file has a ready ladder and the
    /// client's line is under 30 Mbit/s (`maxBitrateKbps`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ladder_url: Option<String>,
    /// The qualities of this film, best first: what lies there, then what would be converted. Only for a request with `levels`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<PlanLevel>,
    /// One HLS list with all of `levels`. The player moves between them by its own measure of the line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels_url: Option<String>,
    /// Only for a request with `automatic`: `levelsUrl` is what to play now. Else `url` is: the line carries the file many times over,
    /// or there is nothing to move between.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_line: bool,
    /// What this person's line carried from this network the last time, in kbit/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_kbps: Option<u32>,
    /// Skippable parts of the file (intro, recap, outro, ...), ordered by start. Always present;
    /// empty when none were found.
    #[serde(default)]
    pub segments: Vec<PlanSegment>,
    /// The preview-thumbnail sheets of the file, when the server made them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trickplay: Option<PlanTrickplay>,
    /// Chapter marks of the file, ordered by start. Always present; empty when none exist.
    #[serde(default)]
    pub chapters: Vec<PlanChapter>,
}

/// What kind of part a [`PlanSegment`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Intro,
    Recap,
    Outro,
    Preview,
    Commercial,
    #[serde(other)]
    Unknown,
}

/// A part of the file a player can skip (`startMs`..`endMs`, in the file's own time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanSegment {
    pub kind: SegmentKind,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Preview thumbnails: `tileWidth x tileHeight` tiles of `width x height` pixels per sheet, one
/// tile every `intervalMs`. Sheet `n` is `urlTemplate` with `{index}` replaced by `n`; fetch it
/// with the same credentials as any other API call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanTrickplay {
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub thumbnail_count: u32,
    pub interval_ms: u32,
    pub url_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanChapter {
    pub start_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One version of a file in a plan.
/// One file of a film in parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanPart {
    pub file_id: Id,
    /// 1-based part number from the file name.
    pub part_no: u32,
    pub duration_ms: i64,
    /// Where the part starts inside the whole film.
    pub offset_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanVersion {
    /// `original` or the level folder (`720p`).
    pub id: String,
    /// `original` or `optimized`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Declared rate of the version in kbit/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
}

/// `GET /playback/bandwidth` answers with bytes; this is what `GET /playback/bandwidth/last` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BandwidthLast {
    /// The speed of the caller's last test in kbit/s, if one is younger than a week.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kbps: Option<u32>,
    /// Measured on the network this question came from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProgressRequest {
    pub position_ms: i64,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_index: Option<i32>,
    /// What the line carries, in kbit/s, measured by the player from the pieces of this film. Kept for the next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_kbps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StopRequest {
    pub position_ms: i64,
}

/// `GET /search`: hits grouped by kind, best first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub movies: Vec<super::Item>,
    pub series: Vec<super::Item>,
    pub episodes: Vec<super::Item>,
    pub music: Vec<super::Item>,
    pub people: Vec<PersonHit>,
    /// The series of every episode in `episodes`, by episode id.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub episode_series: std::collections::BTreeMap<String, super::HomeSeries>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PersonHit {
    pub id: Id,
    pub name: String,
    /// Absent = there is no picture, so none has to be asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_tag: Option<String>,
    /// TMDB's number of the person, when it is known (`GET /discover/person/{id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<i64>,
}
