#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Every file in `tests/fuzz-regressions/` (inputs that once crashed a fuzz target, or hostile
//! samples) must parse or fail cleanly, never panic.

#[test]
fn regression_inputs_never_panic() {
    let dir = format!("{}/tests/fuzz-regressions", env!("CARGO_MANIFEST_DIR"));
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let bytes = std::fs::read(e.unwrap().path()).unwrap();
        let _ = engine_media::parse_ffprobe_json(&bytes);
        let _ = engine_media::parse_chapters(&bytes);
        n += 1;
    }
    assert!(n >= 2);
}
