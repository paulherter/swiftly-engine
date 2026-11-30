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

/// Counters of one finished scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanStats {
    pub files_seen: u64,
    pub items_added: u64,
    pub items_updated: u64,
    pub missing: u64,
    pub unreadable: u64,
    pub tier1_ok: u64,
    pub tier1_over_budget: u64,
    pub ms: u64,
}
