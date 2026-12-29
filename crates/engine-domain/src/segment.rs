//! Media segments: intro, recap, outro, preview of one item (ZIELE 2a).

use serde::{Deserialize, Serialize};
use swiftly_proto::Id;

use crate::error::Result;

/// Jellyfin's `MediaSegmentType` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SegmentKind {
    Unknown,
    Commercial,
    Preview,
    Recap,
    Outro,
    Intro,
}

impl SegmentKind {
    pub const ALL: [SegmentKind; 6] = [
        SegmentKind::Unknown,
        SegmentKind::Commercial,
        SegmentKind::Preview,
        SegmentKind::Recap,
        SegmentKind::Outro,
        SegmentKind::Intro,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            SegmentKind::Unknown => "Unknown",
            SegmentKind::Commercial => "Commercial",
            SegmentKind::Preview => "Preview",
            SegmentKind::Recap => "Recap",
            SegmentKind::Outro => "Outro",
            SegmentKind::Intro => "Intro",
        }
    }

    pub fn parse(s: &str) -> Option<SegmentKind> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str().eq_ignore_ascii_case(s.trim()))
    }
}

/// Where a segment came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SegmentSource {
    Chapter,
    Fingerprint,
    Blackframe,
    Manual,
}

impl SegmentSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            SegmentSource::Chapter => "chapter",
            SegmentSource::Fingerprint => "fingerprint",
            SegmentSource::Blackframe => "blackframe",
            SegmentSource::Manual => "manual",
        }
    }

    pub fn parse(s: &str) -> Option<SegmentSource> {
        [
            SegmentSource::Chapter,
            SegmentSource::Fingerprint,
            SegmentSource::Blackframe,
            SegmentSource::Manual,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaSegment {
    pub id: Id,
    pub item_id: Id,
    pub kind: SegmentKind,
    pub start_ms: i64,
    pub end_ms: i64,
    pub source: SegmentSource,
    /// 0..=100.
    pub confidence: u8,
}

pub trait SegmentRepo: Send + Sync {
    /// Segments of an item, ordered by start.
    fn list(&self, item: Id) -> Result<Vec<MediaSegment>>;
    /// Replaces the item's segments of `source` (other sources stay). Every write moves the
    /// item's `rev`.
    fn replace(
        &self,
        item: Id,
        source: SegmentSource,
        rule_version: u32,
        segs: Vec<MediaSegment>,
    ) -> Result<()>;
    /// `rule_version` of the last `replace` of this source for the item (0 = never).
    fn rule_version(&self, item: Id, source: SegmentSource) -> Result<u32>;
}
