use std::path::Path;

use crate::event::Event;
use crate::job::JobSpec;
use crate::upsert::Tier1Info;

/// Where the scanner (and others) enqueue background work. Implemented by `engine-jobs`.
pub trait JobSink: Send + Sync {
    fn enqueue(&self, spec: JobSpec);
}

/// Where components announce events. Implemented by the `EventBus` in `engine-jobs`.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}

/// Chapter marks as `(start_ms, title)`.
pub type ChapterMarks = Vec<(i64, Option<String>)>;

/// Reads the container header of a media file (Tier 1). Implemented by `engine-media`.
pub trait HeaderProbe: Send + Sync {
    fn probe(&self, path: &Path, budget: ProbeBudget) -> Result<Tier1Info, ProbeError>;

    /// Like [`HeaderProbe::probe`], plus the chapter marks the file carries (m4b chapters, ID3
    /// `CHAP`) as `(start_ms, title)`. Only audiobook libraries ask for them. No default on purpose:
    /// a wrapper that forgot to forward it silently dropped every m4b chapter.
    fn probe_with_chapters(
        &self,
        path: &Path,
        budget: ProbeBudget,
    ) -> Result<(Tier1Info, ChapterMarks), ProbeError>;
}

/// How much one Tier-1 read may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeBudget {
    /// Bytes read from the start (default 2 MiB).
    pub head_bytes: u64,
    /// Bytes read from the end, only to find a `moov` box there (default 8 MiB).
    pub tail_bytes: u64,
    pub max_time_ms: u64,
}

impl ProbeBudget {
    pub const HEAD_BYTES: u64 = 2 * 1024 * 1024;
    pub const TAIL_BYTES: u64 = 8 * 1024 * 1024;

    /// Start value for local disks (the M0 spike sets the final numbers).
    pub const fn local() -> Self {
        ProbeBudget {
            head_bytes: Self::HEAD_BYTES,
            tail_bytes: Self::TAIL_BYTES,
            max_time_ms: 250,
        }
    }

    /// Start value for network shares.
    pub const fn smb() -> Self {
        ProbeBudget {
            head_bytes: Self::HEAD_BYTES,
            tail_bytes: Self::TAIL_BYTES,
            max_time_ms: 2000,
        }
    }
}

/// Why a Tier-1 read gave nothing. The probe never panics, also not on truncated files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    #[error("over budget")]
    OverBudget,
    #[error("unsupported container")]
    Unsupported,
    #[error("corrupt header")]
    Corrupt,
    #[error("io error")]
    Io,
}
