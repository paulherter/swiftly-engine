//! Remux and transcode (ARCHITECTURE.md 2.6, SECURITY.md 2.6). Blocking API: adapters call it
//! through `spawn_blocking`. No shell, no request string in argv, one process group per job.

pub mod argv;
pub mod audio;
pub mod chain;
pub mod chapters;
pub mod codecs;
pub mod disc;
pub mod fmp4;
pub mod hw;
pub mod keyframes;
pub mod ladder;
pub mod live;
pub mod loudness;
pub mod manager;
pub mod mkv_cues;
pub mod proc;
pub mod report;
pub mod samecut;
pub mod segments;
pub mod soundprint;
pub mod subs;
pub mod tonemap;
pub mod trickplay;

pub use argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv, build_probe_argv};
pub use chain::{ASS_FONTS, ASS_SRC, AssBurn};
pub use hw::{HwInfo, cached, detect};
pub use keyframes::{KeyframeIndex, Segment, SegmentPlan, playlist};
pub use live::{LiveCard, LivePicture, LiveSound, LiveSpec};
pub use manager::{
    ActiveJob, Limits, OpenRequest, SegmentFile, SessionInfo, TranscodeManager, Waiter,
};
pub use report::{DeviceReport, Hint, HwReport, Method, ProbeEnv};
pub use tonemap::{CpuFilters, ToneMap};

/// The init segment is addressed as segment `-1` (Jellyfin naming: `hls1/main/-1.mp4`).
pub const INIT_INDEX: i64 = -1;
/// Target segment length in seconds.
pub const SEGMENT_SECS: u32 = 6;
/// Length of the pieces of a converted picture: the first one is on its way in a third of the time, after a
/// start, a jump and a change of quality alike. The encoder sets its own key frames, so any length fits.
pub const ENCODE_SEGMENT_SECS: u32 = 2;
