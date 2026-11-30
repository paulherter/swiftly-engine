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
}

/// What a Tier-1 header read finds (`media_info` + `media_stream`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tier1Info {
    pub container: String,
    pub duration_ms: Option<i64>,
    pub bitrate: Option<i64>,
    pub streams: Vec<StreamRow>,
}

/// One file of an item. `(dir, name)` identifies the file row; its id stays stable on rescan.
#[derive(Debug, Clone, PartialEq)]
pub struct FileUpsert {
    pub dir: DirRef,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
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
