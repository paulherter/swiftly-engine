//! A file that is called a song or a film but is a list of other files: the background jobs do not follow it.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::common::{clip, have_ffmpeg};

const FFMPEG: &str = "ffmpeg";

#[test]
fn loudness_measures_a_song_and_no_list_of_songs() {
    if !have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    let measure =
        |p: &Path| engine_ffmpeg::loudness::measure(Path::new(FFMPEG), false, p, &stop, &pause);
    for ext in ["flac", "mp3", "m4a", "ogg", "aiff", "wv"] {
        let song = dir.path().join(format!("song.{ext}"));
        let ok = std::process::Command::new(FFMPEG)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=3"])
            .arg(&song)
            .status()
            .unwrap();
        assert!(ok.success(), "{ext}");
        assert!(measure(&song).is_some(), "{ext}");
    }
    let list = dir.path().join("list.flac");
    std::fs::write(&list, "ffconcat version 1.0\nfile song.flac\n").unwrap();
    assert_eq!(measure(&list), None);
}

#[test]
fn a_chapter_picture_comes_from_a_film_and_from_no_list_of_films() {
    if !have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    let picture = |p: &Path, out: &str| {
        let out = dir.path().join(out);
        let limit = Duration::from_secs(30);
        engine_ffmpeg::chapters::extract(
            Path::new(FFMPEG),
            false,
            p,
            1000,
            &out,
            limit,
            &stop,
            &pause,
        )
        .is_ok()
    };
    let film = clip(dir.path(), "film.mkv", 3, "aac");
    assert!(picture(&film, "1.jpg"));
    let list = dir.path().join("list.mkv");
    std::fs::write(&list, "ffconcat version 1.0\nfile film.mkv\n").unwrap();
    assert!(!picture(&list, "2.jpg"));
}
