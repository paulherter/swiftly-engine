#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::Command;

use engine_ffmpeg::keyframes::{keyframe_index, parse_probe};
use engine_ffmpeg::mkv_cues::index_from_cues;

use crate::common;

/// Real ffmpeg: the cues of a generated MKV give the same keyframes as the ffprobe packet scan,
/// and `keyframe_index` caches the cue result. Skipped without ffmpeg.
#[test]
fn cues_match_the_packet_scan() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mkv = common::clip_gop(dir.path(), "c.mkv", 40, "aac", 50);
    let from_cues = index_from_cues(&mkv).expect("mkv written by ffmpeg has cues");
    let out = Command::new("ffprobe")
        .args(engine_ffmpeg::build_probe_argv(&mkv))
        .output()
        .unwrap();
    let scan = parse_probe(&String::from_utf8_lossy(&out.stdout));
    assert_eq!(from_cues.keyframes.len(), scan.keyframes.len());
    for (a, b) in from_cues.keyframes.iter().zip(&scan.keyframes) {
        assert!((a - b).abs() < 0.002, "cue {a} vs packet {b}");
    }
    assert!((from_cues.duration - scan.duration).abs() < 0.1);

    // Through the public entry: a bogus ffprobe path proves no scan ran, and the cache is written.
    let cache = dir.path().join("cache");
    let meta = std::fs::metadata(&mkv).unwrap();
    let got = keyframe_index(
        Path::new("/nonexistent/ffprobe"),
        &mkv,
        meta.len(),
        1,
        &cache,
    )
    .unwrap();
    assert_eq!(got, from_cues);
    assert!(
        engine_ffmpeg::keyframes::cached_index(&mkv, meta.len(), 1, &cache).is_some(),
        "result is cached"
    );
}

#[test]
fn a_non_matroska_file_has_no_cue_index() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mp4 = common::clip(dir.path(), "c.mp4", 6, "aac");
    assert!(index_from_cues(&mp4).is_none());
}

/// ffprobe ends with exit 0 when reading breaks off in mid-file (a share that went away): the
/// list is short, the duration from the header is the whole one.
#[test]
fn a_packet_scan_that_broke_off_is_not_kept_as_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("film.mp4");
    std::fs::write(&file, b"no matroska").unwrap();
    let probe = |name: &str, body: &str| {
        let p = dir.path().join(name);
        common::script(&p, body);
        p
    };
    let cut = "printf 'packet,0.000000,K__\\npacket,600.000000,K__\\nformat,3600.0\\n'";
    let whole = "printf 'packet,0.000000,K__\\npacket,600.000000,K__\\npacket,3590.000000,K__\\nformat,3600.0\\n'";
    let marker = dir.path().join("first");
    let m = marker.display();

    // The share comes back: the second read has it all, and that one is kept.
    let hiccup = probe(
        "hiccup.sh",
        &format!("if [ -e '{m}' ]; then {whole}; else touch '{m}'; {cut}; fi"),
    );
    let cache = dir.path().join("cache");
    let got = keyframe_index(&hiccup, &file, 1, 1, &cache).unwrap();
    assert_eq!(got.keyframes, [0.0, 600.0, 3590.0]);

    // A file whose picture really ends early reads the same twice and is taken as it is.
    let short = probe("short.sh", cut);
    let cache = dir.path().join("cache2");
    let got = keyframe_index(&short, &file, 1, 1, &cache).unwrap();
    assert_eq!(got.keyframes, [0.0, 600.0]);
}

/// A scan reads the whole file. A second one is only for lists that look broken off.
#[test]
fn a_packet_scan_without_a_sign_of_a_break_reads_the_file_once() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("film.mp4");
    std::fs::write(&file, b"no matroska").unwrap();
    let reads = |name: &str, list: &str| {
        let (p, count) = (dir.path().join(name), dir.path().join(format!("{name}.n")));
        // Like ffprobe: the length of the picture only for those who ask for it.
        common::script(
            &p,
            &format!(
                "echo x >> '{}'\ncase \"$*\" in *stream=duration*) s=1;; *) s=;; esac\n{list}\nprintf 'format,3600.0\\n'",
                count.display()
            ),
        );
        let got = keyframe_index(&p, &file, 1, 1, &dir.path().join(format!("{name}.c"))).unwrap();
        let n = std::fs::read_to_string(&count).unwrap().lines().count();
        (n, got.keyframes)
    };
    // No packet has a time: nothing says where the list ends.
    let r = reads("untimed", "printf 'packet,N/A,K__\\npacket,N/A,___\\n'");
    assert_eq!(r, (1, vec![]));
    // The picture ends long before the sound, and the header says so.
    let list = "printf 'packet,0.000000,K__\\npacket,600.000000,K__\\n'";
    let r = reads(
        "short",
        &format!("{list}\n[ -z \"$s\" ] || printf 'stream,605.0\\n'"),
    );
    assert_eq!(r, (1, vec![0.0, 600.0]));
    // The header promises more picture than the list has.
    let r = reads(
        "cut",
        &format!("{list}\n[ -z \"$s\" ] || printf 'stream,3600.0\\n'"),
    );
    assert_eq!(r, (2, vec![0.0, 600.0]));
    // No packet at all.
    let r = reads("empty", ":");
    assert_eq!(r, (2, vec![]));
}
