#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Never panics, whatever ffprobe (or a hostile file through it) printed.
    let _ = engine_media::parse_ffprobe_json(data);
    let _ = engine_media::parse_chapters(data);
});
