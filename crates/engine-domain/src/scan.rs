use serde::{Deserialize, Serialize};

/// The state of one library scan: one enum, transitions in one place (`engine-scan::state`).
/// Order: `Checking -> Walking -> Parsing -> Probing -> Reconciling -> Done`; an abort is
/// `Failed`, an unreachable root is `Offline`. `Parsing` is P2a (parse + persist, titles from
/// names), `Probing` is P2b (Tier 1 header reads inline). `Done` is NOT the "searchable" mark:
/// that is `Event::ScanProgress { searchable: true }` after P2a.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ScanState {
    Idle,
    Checking,
    Walking { dirs_seen: u64 },
    Parsing { done: u64, total: u64 },
    Probing { done: u64, total: u64 },
    Reconciling,
    Done { stats: ScanStats },
    Failed { reason: String },
    Offline,
}

impl ScanState {
    /// No scan work is running in this state.
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            ScanState::Idle
                | ScanState::Done { .. }
                | ScanState::Failed { .. }
                | ScanState::Offline
        )
    }
}

/// Why a class of files is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnreadReason {
    /// `.iso`, `.img`, `.nrg`: listed as unread until disc images can be opened.
    DiscImage,
    /// `.strm` can name any path or URL; never read (SECURITY.md).
    Strm,
    /// A `.vob` or `.ifo` outside a `VIDEO_TS` folder.
    DiscPart,
}

impl UnreadReason {
    /// The short sentence for people (German, as shown in the apps).
    pub const fn text(self) -> &'static str {
        match self {
            UnreadReason::DiscImage => "Disc-Abbild, kommt später",
            UnreadReason::Strm => "aus Sicherheitsgründen aus",
            UnreadReason::DiscPart => "DVD-Teil ohne VIDEO_TS-Ordner",
        }
    }
}

/// `count` files of one extension that a scan saw and did not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadClass {
    /// Lower-case extension without the dot.
    pub ext: String,
    pub reason: UnreadReason,
    pub count: u64,
}

/// "12 Dateien nicht gelesen: 8 × .iso (Disc-Abbild, kommt später), 4 × .strm (...)".
/// `None` when nothing was left out.
pub fn unread_summary(classes: &[UnreadClass]) -> Option<String> {
    let total: u64 = classes.iter().map(|c| c.count).sum();
    if total == 0 {
        return None;
    }
    let parts: Vec<String> = classes
        .iter()
        .filter(|c| c.count > 0)
        .map(|c| format!("{} × .{} ({})", c.count, c.ext, c.reason.text()))
        .collect();
    let noun = if total == 1 { "Datei" } else { "Dateien" };
    Some(format!(
        "{total} {noun} nicht gelesen: {}",
        parts.join(", ")
    ))
}

/// Counters of one finished scan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanStats {
    pub files_seen: u64,
    pub items_added: u64,
    pub items_updated: u64,
    pub missing: u64,
    pub unreadable: u64,
    pub tier1_ok: u64,
    pub tier1_over_budget: u64,
    pub ms: u64,
    /// Files seen and left out, per class. A scan of a few paths keeps the last full list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<UnreadClass>,
    /// Folders of the library that could not be reached: nothing in them was looked at.
    #[serde(default)]
    pub offline_roots: u32,
    /// When the last scan of the whole library ended that reached everything (unix ms). A scan of
    /// a few paths keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_at: Option<i64>,
}
