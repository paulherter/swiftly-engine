//! Media probing: the ffprobe adapter for the `HeaderProbe` port, a panic-free parser of
//! ffprobe's JSON, chapters and ffmpeg thumbnails. No shell, typed arguments only
//! (SECURITY.md 2.6, 2.20).
//!
//! Tonight's path is ffprobe (plan tier 2). The native MKV/MP4 header reader (tier 1) is not
//! built yet; it will implement the same `HeaderProbe` trait.

pub mod charset;
pub mod cue;
mod exec;
pub mod exif;
pub mod id3;
pub mod m3u;
mod parse;
mod probe;

pub use parse::{Chapter, parse_chapters, parse_ffprobe_json};
pub use probe::{FfprobeProbe, MAX_PROBE_JSON, MAX_THUMB_BYTES, THUMB_WIDTH, Thumbnailer};
