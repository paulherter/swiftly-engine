#![allow(clippy::unwrap_used, clippy::expect_used)]
//! One FLAC album file plus a hand-written `.cue`: twelve tracks, each a slice of the file.
//! Real ffmpeg and ffprobe; skipped when they are not on PATH.

use crate::common::*;

use std::process::Command;
use std::sync::Arc;

use engine_domain::{HeaderProbe, ItemKind, ItemRepo, LibraryKind};
use engine_media::FfprobeProbe;
use engine_scan::{Repos, ScanConfig, Scanner};
use engine_testkit::FakeRepos;

#[test]
fn cue_album_is_twelve_tracks() {
    let tools = FfprobeProbe::from_path();
    if !tools.available() || Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let t = Tmp::new("cue12");
    let dir = t.0.join("The Band/Live");
    std::fs::create_dir_all(&dir).unwrap();
    // 12 tracks of 5 s: a 60 s FLAC made by ffmpeg.
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=60")
        .arg(dir.join("Live.flac"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut cue = String::from(
        "REM DATE 1999\nPERFORMER \"The Band\"\nTITLE \"Live\"\nFILE \"Live.wav\" WAVE\n",
    );
    for n in 1..=12u32 {
        cue.push_str(&format!(
            "  TRACK {n:02} AUDIO\n    TITLE \"Song {n}\"\n    INDEX 01 {:02}:{:02}:00\n",
            (n - 1) * 5 / 60,
            (n - 1) * 5 % 60
        ));
    }
    std::fs::write(dir.join("Live.cue"), cue).unwrap();

    let repos = FakeRepos::new();
    let cache = Tmp::new("cue12cache");
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::new(tools) as Arc<dyn HeaderProbe>,
        ScanConfig::new(cache.0.clone()),
    );
    let lib = engine_domain::LibraryRepo::create(
        &repos,
        engine_domain::NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Music,
            roots: vec![t.0.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let rep = scanner.scan_library(lib.id).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let mut tracks: Vec<_> = repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::Track)
        .collect();
    assert_eq!(tracks.len(), 12, "one track per cue entry");
    tracks.sort_by_key(|t| t.numbers.as_ref().and_then(|n| n.episode));
    let ids: Vec<_> = tracks.iter().map(|t| t.id).collect();
    let cuts = ItemRepo::cue_tracks(&repos, &ids).unwrap();
    assert_eq!(cuts.len(), 12);
    for (i, tr) in tracks.iter().enumerate() {
        assert_eq!(tr.title, format!("Song {}", i + 1));
        let c = cuts[&tr.id];
        assert_eq!(c.offset_ms, i as i64 * 5000);
        // The last track ends with the file (60 s, give or take the encoder's padding).
        let d = c.duration_ms.expect("the file length was known");
        assert!((d - 5000).abs() < 300, "track {} runs {d} ms", i + 1);
        // Every track reaches the one album file.
        let view = ItemRepo::by_id(&repos, tr.id).unwrap().unwrap();
        assert_eq!(view.files.len(), 1, "track {}", i + 1);
        assert_eq!(view.files[0].name, "Live.flac");
    }
    // One album with the sheet's name and artist.
    let albums = repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::Album)
        .count();
    assert_eq!(albums, 1);
}

/// An album directory with a 60 s FLAC and a 12-track sheet, scanned once. `None` without ffmpeg.
struct CueWorld {
    _t: Tmp,
    _cache: Tmp,
    dir: std::path::PathBuf,
    repos: FakeRepos,
    scanner: Scanner,
    lib: engine_domain::Id,
}

fn sheet(tracks: u32) -> String {
    let mut cue = String::from(
        "REM DATE 1999\nPERFORMER \"The Band\"\nTITLE \"Live\"\nFILE \"Live.wav\" WAVE\n",
    );
    for n in 1..=tracks {
        cue.push_str(&format!(
            "  TRACK {n:02} AUDIO\n    TITLE \"Song {n}\"\n    INDEX 01 {:02}:{:02}:00\n",
            (n - 1) * 5 / 60,
            (n - 1) * 5 % 60
        ));
    }
    cue
}

fn cue_world(name: &str) -> Option<CueWorld> {
    let tools = FfprobeProbe::from_path();
    if !tools.available() || Command::new("ffmpeg").arg("-version").output().is_err() {
        return None;
    }
    let t = Tmp::new(name);
    let dir = t.0.join("The Band/Live");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=60")
        .arg(dir.join("Live.flac"))
        .output()
        .unwrap();
    assert!(out.status.success());
    std::fs::write(dir.join("Live.cue"), sheet(12)).unwrap();
    let repos = FakeRepos::new();
    let cache = Tmp::new(&format!("{name}cache"));
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::new(tools) as Arc<dyn HeaderProbe>,
        ScanConfig::new(cache.0.clone()),
    );
    let lib = engine_domain::LibraryRepo::create(
        &repos,
        engine_domain::NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Music,
            roots: vec![t.0.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let rep = scanner.scan_library(lib.id).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    Some(CueWorld {
        _t: t,
        _cache: cache,
        dir,
        repos,
        scanner,
        lib: lib.id,
    })
}

/// The tracks a listing would show: not missing, and the album file reachable through them.
fn live_tracks(w: &CueWorld) -> Vec<engine_domain::ItemRow> {
    let mut v: Vec<_> = w
        .repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::Track && i.missing_since.is_none())
        .collect();
    v.sort_by_key(|t| t.numbers.as_ref().and_then(|n| n.episode));
    v
}

#[test]
fn removed_cue_leaves_one_track_and_no_ghosts() {
    let Some(w) = cue_world("cuegone") else {
        return;
    };
    assert_eq!(live_tracks(&w).len(), 12);
    std::fs::remove_file(w.dir.join("Live.cue")).unwrap();
    let rep = w.scanner.scan_library(w.lib).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let live = live_tracks(&w);
    assert_eq!(live.len(), 1, "the file alone is one track");
    // The old tracks 2..12 have no slice and no file any more.
    let all: Vec<_> = w
        .repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::Track)
        .collect();
    let ids: Vec<_> = all.iter().map(|t| t.id).collect();
    let cuts = ItemRepo::cue_tracks(&w.repos, &ids).unwrap();
    assert!(cuts.is_empty(), "{} stale slices", cuts.len());
    for t in all.iter().filter(|t| t.id != live[0].id) {
        let view = ItemRepo::by_id(&w.repos, t.id).unwrap().unwrap();
        assert!(
            view.files.is_empty(),
            "ghost {} still has the file",
            t.title
        );
    }
}

#[test]
fn shrunk_cue_keeps_only_the_listed_tracks() {
    let Some(w) = cue_world("cueshrink") else {
        return;
    };
    std::fs::remove_file(w.dir.join("Live.cue")).unwrap();
    std::fs::write(w.dir.join("Live.cue"), sheet(3)).unwrap();
    let rep = w.scanner.scan_library(w.lib).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let live = live_tracks(&w);
    let titles: Vec<_> = live.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, ["Song 1", "Song 2", "Song 3"]);
    let ids: Vec<_> = live.iter().map(|t| t.id).collect();
    assert_eq!(ItemRepo::cue_tracks(&w.repos, &ids).unwrap().len(), 3);
    let all_cuts = {
        let every: Vec<_> = w
            .repos
            .all_items()
            .into_iter()
            .filter(|i| i.kind == ItemKind::Track)
            .map(|t| t.id)
            .collect();
        ItemRepo::cue_tracks(&w.repos, &every).unwrap().len()
    };
    assert_eq!(all_cuts, 3, "no slice of a dropped track is left");
}
