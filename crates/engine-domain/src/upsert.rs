//! The write model of the scanner: what `ItemRepo::upsert_batch` takes.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::enums::{Confidence, FileKind, ItemKind, Provider};
use swiftly_proto::Id;

/// A directory: the library and its ABSOLUTE path as mounted in the container (`dir.path`).
/// There is no root column; the full file path is `abs_path` + `/` + file name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DirRef {
    pub library: Id,
    pub abs_path: PathBuf,
}

/// Which item is the parent of an upserted item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentRef {
    /// An item that is already stored.
    Existing(Id),
    /// The item at this index in the SAME `upsert_batch` list. The parent stands before its
    /// children (the scanner orders parents first). The index never crosses a batch boundary:
    /// batches are cut at item-tree borders (a series with all seasons and episodes together),
    /// or `InBatch` is turned into `Existing` from the previous batch's returned ids.
    InBatch(usize),
}

/// Season and episode numbers of an episode (or the number of a season/track).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Numbers {
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub end_episode: Option<u32>,
    pub abs_episode: Option<u32>,
    /// Unix ms.
    pub air_date: Option<i64>,
    /// Specials (season 0) only: the season (and episode) this one airs before, or the season it
    /// airs after (NFO `airsbefore_season`, `airsbefore_episode`, `airsafter_season`). None of the
    /// three set: the special stays in season 0 only.
    pub airs_before_season: Option<u32>,
    pub airs_before_episode: Option<u32>,
    pub airs_after_season: Option<u32>,
    /// Scanner only: the file name had an absolute number and no season/episode, so `season` 1 and
    /// `episode` = `abs_episode` are a stand-in until the metadata job maps them (and never again
    /// once it has). Not stored in the episode row; kept in `episode_abs`.
    #[serde(default)]
    pub abs_provisional: bool,
}

/// Kind of a stream in `media_stream.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    Attachment,
}

/// One row of `media_stream` (without the file id). Colour fields use ffprobe's names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamRow {
    pub idx: u32,
    pub kind: Option<StreamKind>,
    pub codec: Option<String>,
    pub profile: Option<String>,
    pub level: Option<i32>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_hi: bool,
    pub is_external: bool,
    pub external_path: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bit_depth: Option<u32>,
    pub frame_rate: Option<f64>,
    pub channels: Option<u32>,
    pub sample_rate: Option<u32>,
    pub channel_layout: Option<String>,
    pub video_range: Option<String>,
    pub dv_profile: Option<u32>,
    pub dv_level: Option<u32>,
    pub dv_bl_compat_id: Option<u32>,
    pub dv_el_present: Option<bool>,
    pub hdr10plus: Option<bool>,
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    pub bit_rate: Option<i64>,
    /// ffprobe `field_order` of a video stream (`progressive`, `tt`, `bb`, `tb`, `bt`); `None` =
    /// unknown (not probed, or the container does not say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_order: Option<String>,
    /// Display-matrix rotation in degrees, normalised to 0, 90, 180 or 270 (a phone clip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<i32>,
    /// Sample aspect ratio as `n:d` (`16:11`); `None` = unknown or square.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar: Option<String>,
}

impl StreamRow {
    /// The picture is interlaced (ffprobe says top or bottom field first, in any order).
    pub fn is_interlaced(&self) -> bool {
        matches!(self.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt"))
    }

    /// Width and height as shown: a clip that is stored lying down is encoded upright.
    pub fn upright(&self) -> (Option<u32>, Option<u32>) {
        if matches!(self.rotation, Some(90 | 270)) {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// Display aspect ratio as `n:d` in lowest terms from the size and the sample aspect ratio;
    /// `None` without a size.
    pub fn display_aspect(&self) -> Option<String> {
        let (w, h) = (u64::from(self.width?), u64::from(self.height?));
        if w == 0 || h == 0 {
            return None;
        }
        let (sn, sd) = self
            .sar
            .as_deref()
            .and_then(|s| s.split_once(':'))
            .and_then(|(n, d)| Some((n.parse::<u64>().ok()?, d.parse::<u64>().ok()?)))
            .filter(|(n, d)| *n > 0 && *d > 0)
            .unwrap_or((1, 1));
        let (mut n, mut d) = (w * sn, h * sd);
        let (mut a, mut b) = (n, d);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        n /= a;
        d /= a;
        Some(format!("{n}:{d}"))
    }
}

/// What a Tier-1 header read finds (`media_info` + `media_stream`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tier1Info {
    pub container: String,
    pub duration_ms: Option<i64>,
    pub bitrate: Option<i64>,
    pub streams: Vec<StreamRow>,
    /// Embedded music tags of an audio-only file (stored in `media_info.probe_json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<MusicTags>,
}

/// Version of the tag reading. A file whose stored `media_info.tag_ver` is lower is read again on
/// the next scan (lyrics and track artist came with 2, the compilation flag and ReplayGain with 3).
pub const TAGS_VERSION: i64 = 3;

/// ReplayGain from the tags of a file, in dB relative to the reference loudness of -18 LUFS (the
/// gain a player adds to reach it). Peaks are linear (1.0 = full scale).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Gain {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_peak: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_peak: Option<f64>,
}

/// The embedded tags the music scan trusts before folder and file names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MusicTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub disc: Option<u32>,
    pub track: Option<u32>,
    pub year: Option<u16>,
    pub genres: Vec<String>,
    /// MusicBrainz ids from the file tags (a UUID each).
    /// The artist of the track (`MUSICBRAINZ_ARTISTID`); the album artist has its own id.
    pub mb_artist_id: Option<String>,
    pub mb_album_artist_id: Option<String>,
    /// The release-track id (`MUSICBRAINZ_RELEASETRACKID`): one track of one release.
    pub mb_track_id: Option<String>,
    /// The recording id (`MUSICBRAINZ_TRACKID` in Picard): the same song on every release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mb_recording_id: Option<String>,
    /// The code of the recording (`ISRC`, ID3 `TSRC`), 12 signs without dashes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    pub mb_album_id: Option<String>,
    pub mb_release_group_id: Option<String>,
    /// The compilation flag (ID3 `TCMP`, MP4 `cpil`, Vorbis `COMPILATION`): the album has many artists.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compilation: bool,
    /// Embedded lyrics (ID3 USLT/SYLT, Vorbis `LYRICS`, MP4 `\u{a9}lyr`): plain text or LRC lines
    /// (`[mm:ss.xx]text`; synced ID3 lyrics are stored in this form). At most 64 KB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<String>,
    /// ReplayGain (`REPLAYGAIN_*`, Opus `R128_*`); `None` when the file has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<Gain>,
    /// EXIF summary of a photo (the same `probe_json` holds it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exif: Option<PhotoExif>,
}

/// What the scanner reads from the header of a photo, without decoding it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PhotoExif {
    /// Date taken as Unix ms (the camera clock read as UTC: EXIF has no zone).
    pub taken_ms: Option<i64>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// EXIF orientation 1..=8.
    pub orientation: Option<u8>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub software: Option<String>,
    /// Seconds.
    pub exposure_time: Option<f64>,
    /// Millimetres.
    pub focal_length: Option<f64>,
    /// F-number.
    pub aperture: Option<f64>,
    pub iso: Option<u32>,
    /// Degrees, south and west negative.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Metres above sea level.
    pub altitude: Option<f64>,
}

/// One file of an item. `(dir, name)` identifies the file row; its id stays stable on rescan.
#[derive(Debug, Clone, PartialEq)]
pub struct FileUpsert {
    pub dir: DirRef,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    /// When the file arrived (Unix ms): its creation time, or its mtime when the file system has
    /// none. `None` leaves the stored value alone. Feeds the item's `added_at`.
    pub created_ms: Option<i64>,
    pub inode: Option<u64>,
    pub kind: FileKind,
    pub part_no: Option<u32>,
    pub version_label: Option<String>,
    /// 0 name only, 1 header read, 2 ffprobe.
    pub probe_tier: u8,
    pub media: Option<Tier1Info>,
    /// Set by the scanner when it found this file by inode + size + mtime (a move or rename):
    /// the writer MOVES that row to `(dir, name)` instead of creating a new one, keeps its
    /// `file.id`, clears `missing_since`/`unreadable_since` and updates the other fields. An
    /// unknown id is `NotFound`; a different row already at `(dir, name)` is `Invalid`.
    pub existing_file: Option<Id>,
}

/// One item to create or update, with its files.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemUpsert {
    pub library: Id,
    pub kind: ItemKind,
    pub parent: Option<ParentRef>,
    /// Set by the scanner after the matching rule (ARCHITECTURE.md 2.2). `None` = a new item:
    /// the writer makes a fresh v7 id and never derives an id from keys.
    pub existing: Option<Id>,
    /// Matching help for rescans. NOT unique, not even per library.
    pub logical_key: String,
    /// Never empty, never the item id.
    pub content_key: String,
    pub title: String,
    pub original_title: Option<String>,
    pub sort_title: String,
    pub year: Option<i32>,
    pub premiere_at: Option<i64>,
    pub numbers: Option<Numbers>,
    pub confidence: Confidence,
    pub provider_ids: Vec<(Provider, String)>,
    pub files: Vec<FileUpsert>,
}
