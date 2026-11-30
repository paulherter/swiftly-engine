//! `MediaSourceInfo`, `MediaStream`, `PlaybackInfoResponse` (02 section 3.6, 4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::enums::{
    MediaProtocol, MediaSourceType, MediaStreamType, PlaybackErrorCode, SubtitleDeliveryMethod,
    VideoRangeType,
};
use crate::id::Id;
use crate::ticks::Ticks;

/// One playable file of an item. `Id` is the `file.id`; one source per `file` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaSourceInfo {
    pub protocol: MediaProtocol,
    pub id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "Type")]
    pub kind: MediaSourceType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub is_remote: bool,
    /// Spelled `ETag` on a media source (the item DTO's `Etag` differs; both are in the spec).
    #[serde(default, rename = "ETag", skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_time_ticks: Option<Ticks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    /// `VideoFile` for ordinary files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_type: Option<String>,
    #[serde(default)]
    pub supports_transcoding: bool,
    #[serde(default)]
    pub supports_direct_stream: bool,
    #[serde(default)]
    pub supports_direct_play: bool,
    #[serde(default)]
    pub supports_probing: bool,
    #[serde(default)]
    pub read_at_native_framerate: bool,
    #[serde(default)]
    pub ignore_dts: bool,
    #[serde(default)]
    pub ignore_index: bool,
    #[serde(default, rename = "GenPtsInput")]
    pub gen_pts_input: bool,
    #[serde(default)]
    pub is_infinite_stream: bool,
    #[serde(default)]
    pub requires_opening: bool,
    #[serde(default)]
    pub requires_closing: bool,
    #[serde(default)]
    pub requires_looping: bool,
    #[serde(default)]
    pub has_segments: bool,
    /// Always present as an array (clients call `.filter` on it).
    #[serde(default)]
    pub media_streams: Vec<MediaStream>,
    #[serde(default)]
    pub media_attachments: Vec<MediaAttachment>,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default)]
    pub required_http_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_audio_stream_index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_subtitle_stream_index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcoding_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcoding_sub_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcoding_container: Option<String>,
}

/// `MediaStream`. `Index` is global over all stream types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaStream {
    pub index: i32,
    #[serde(rename = "Type")]
    pub kind: MediaStreamType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_forced: bool,
    #[serde(default)]
    pub is_external: bool,
    #[serde(default)]
    pub is_hearing_impaired: bool,
    #[serde(default)]
    pub is_interlaced: bool,
    #[serde(default)]
    pub is_text_subtitle_stream: bool,
    #[serde(default)]
    pub supports_external_stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_layout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_frame_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real_frame_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_transfer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_primaries: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_range_type: Option<VideoRangeType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dv_profile: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dv_level: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dv_bl_signal_compatibility_id: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_method: Option<SubtitleDeliveryMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_url: Option<String>,
    /// Path of an external subtitle file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `MediaAttachment` (fonts in MKV).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaAttachment {
    pub index: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// `ChapterInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ChapterInfo {
    pub start_position_ticks: Ticks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_tag: Option<String>,
}

/// Answer of `POST /Items/{id}/PlaybackInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackInfoResponse {
    pub media_sources: Vec<MediaSourceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<PlaybackErrorCode>,
}

/// Body of `POST /Items/{id}/PlaybackInfo` (`PlaybackInfoDto`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackInfoDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_streaming_bitrate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time_ticks: Option<Ticks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_stream_index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_stream_index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_audio_channels: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_source_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_stream_id: Option<String>,
    /// The client's device profile, kept as it came (the play-plan crate reads it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_profile: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_direct_play: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_direct_stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_transcoding: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_video_stream_copy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_audio_stream_copy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_open_live_stream: Option<bool>,
}
