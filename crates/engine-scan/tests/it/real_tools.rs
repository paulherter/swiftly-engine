#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The scanner with the real ffprobe and ffmpeg. Skipped when they are not on PATH.

use crate::common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use common::*;
use engine_domain::{HeaderProbe, ImageOwner, ImageRepo, ItemKind, LibraryKind, StreamKind};
use engine_media::{FfprobeProbe, Thumbnailer};
use engine_scan::{Repos, ScanConfig, Scanner};
use engine_testkit::FakeRepos;

fn clip(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=size=640x360:rate=25:duration=3")
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=duration=3",
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scans_probes_and_thumbnails_with_real_tools_including_dash_names() {
    let tools = FfprobeProbe::from_path();
    if !tools.available() || Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let t = Tmp::new("real");
    clip(&t.0.join("-dash (2020)/-dash (2020).mkv"));
    clip(&t.0.join("concat:a|b (2021)/concat:a|b (2021).mp4"));
    clip(&t.0.join("Normal (2019)/Normal (2019) [Bluray-1080p].mkv"));
    std::fs::create_dir_all(t.0.join("Junk (2018)")).unwrap();
    std::fs::write(t.0.join("Junk (2018)/Junk (2018).mkv"), b"not a video").unwrap();

    let repos = FakeRepos::new();
    let cache = Tmp::new("realcache");
    let tools = Arc::new(tools);
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::clone(&tools) as Arc<dyn HeaderProbe>,
        ScanConfig::new(cache.0.clone()),
    )
    .with_thumbnailer(Arc::clone(&tools) as Arc<dyn Thumbnailer>);
    let lib = engine_domain::LibraryRepo::create(
        &repos,
        engine_domain::NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Movies,
            roots: vec![t.0.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let rep = scanner.scan_library(lib.id).unwrap();
    assert_eq!(rep.stats.tier1_ok, 3, "{:?}", rep.errors);
    assert_eq!(
        rep.stats.unreadable, 1,
        "the junk file is skipped, not fatal"
    );
    assert_eq!(rep.thumbnails, 3);
    let movies: Vec<_> = repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::Movie)
        .collect();
    assert_eq!(movies.len(), 4);
    for m in movies.iter().filter(|m| m.title != "Junk") {
        let info = engine_domain::FileRepo::media_info(&repos, m.files[0].id)
            .unwrap()
            .unwrap();
        assert!(
            info.streams
                .iter()
                .any(|s| s.kind == Some(StreamKind::Video)),
            "{}",
            m.title
        );
        let imgs = ImageRepo::list(&repos, ImageOwner::Item, m.id).unwrap();
        assert_eq!(imgs.len(), 1, "{}", m.title);
        assert!(Path::new(&imgs[0].path).starts_with(&cache.0));
        assert!(
            std::fs::read(&imgs[0].path)
                .unwrap()
                .starts_with(&[0xFF, 0xD8])
        );
    }
}

/// A tagged audio file; with `cover` the picture is embedded (ID3 APIC, FLAC PICTURE, MP4 covr).
fn song(path: &Path, title: &str, cover: Option<&Path>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=2");
    if let Some(img) = cover {
        c.arg("-i").arg(img).args([
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c:v",
            "mjpeg",
            "-disposition:v:0",
            "attached_pic",
        ]);
    }
    let ext = path.extension().unwrap().to_str().unwrap();
    if ext == "mp3" {
        c.args(["-id3v2_version", "3"]);
    }
    c.args([
        "-metadata",
        &format!("title={title}"),
        "-metadata",
        "artist=Band",
        "-metadata",
        "album=Cover Album",
    ]);
    let out = c.arg(path).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn embedded_cover_becomes_the_track_image_and_is_backfilled() {
    let tools = FfprobeProbe::from_path();
    if !tools.available() || Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let t = Tmp::new("cover");
    let art = t.0.join("art.png");
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("color=c=red:s=300x300:d=1")
        .args(["-frames:v", "1"])
        .arg(&art)
        .output()
        .unwrap();
    assert!(out.status.success());
    let album = t.0.join("Band/Cover Album");
    song(&album.join("01 One.mp3"), "One", Some(&art));
    song(&album.join("02 Two.flac"), "Two", Some(&art));
    song(&album.join("03 Three.m4a"), "Three", Some(&art));
    song(&album.join("04 Bare.mp3"), "Bare", None);

    let repos = FakeRepos::new();
    let cache = Tmp::new("covercache");
    let tools = Arc::new(tools);
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::clone(&tools) as Arc<dyn HeaderProbe>,
        ScanConfig::new(cache.0.clone()),
    )
    .with_thumbnailer(Arc::clone(&tools) as Arc<dyn Thumbnailer>);
    let lib = engine_domain::LibraryRepo::create(
        &repos,
        engine_domain::NewLibrary {
            name: "music".into(),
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
    assert_eq!(rep.thumbnails, 3, "{:?}", rep.errors);
    let tracks: Vec<_> = repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::Track)
        .collect();
    assert_eq!(tracks.len(), 4);
    let mut paths = std::collections::HashSet::new();
    for tr in &tracks {
        let imgs = ImageRepo::list(&repos, ImageOwner::Item, tr.id).unwrap();
        if tr.title == "Bare" {
            assert!(imgs.is_empty(), "no picture, no image");
            continue;
        }
        assert_eq!(imgs.len(), 1, "{}", tr.title);
        assert_eq!(imgs[0].kind, "primary");
        assert_eq!(imgs[0].source, "embedded");
        let bytes = std::fs::read(&imgs[0].path).unwrap();
        assert!(bytes.starts_with(&[0xFF, 0xD8]), "{}", tr.title);
        assert!(Path::new(&imgs[0].path).starts_with(cache.0.join("thumbs")));
        paths.insert(imgs[0].path.clone());
    }
    assert_eq!(
        paths.len(),
        1,
        "tracks with the same picture share one file"
    );

    // A library scanned before this existed: the images are gone, a rescan brings them back
    // (the backfill), and the track without a picture is not asked again.
    for tr in &tracks {
        ImageRepo::delete_for_owner(&repos, ImageOwner::Item, tr.id).unwrap();
    }
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::clone(&tools) as Arc<dyn HeaderProbe>,
        ScanConfig::new(cache.0.clone()),
    )
    .with_thumbnailer(Arc::clone(&tools) as Arc<dyn Thumbnailer>);
    let rep = scanner.scan_library(lib.id).unwrap();
    assert_eq!(rep.thumbnails, 3, "{:?}", rep.errors);
    let again = scanner.scan_library(lib.id).unwrap();
    assert_eq!(again.thumbnails, 0, "tried files are left alone");
}

/// The cache was emptied, the database kept (new disk, restored backup): the covers and stills
/// made from the media files come back by themselves after the next start.
#[test]
fn pictures_from_media_files_come_back_when_the_cache_was_emptied() {
    let tools = FfprobeProbe::from_path();
    if !tools.available() || Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let (t, v) = (Tmp::new("lostmusic"), Tmp::new("lostvideo"));
    let art = v.0.join("art.png");
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("color=c=red:s=300x300:d=1")
        .args(["-frames:v", "1"])
        .arg(&art)
        .output()
        .unwrap();
    assert!(out.status.success());
    let album = t.0.join("Band/Cover Album");
    song(&album.join("01 One.mp3"), "One", Some(&art));
    song(&album.join("02 Two.flac"), "Two", Some(&art));
    clip(&v.0.join("Kept (2019)/Kept (2019).mkv"));
    clip(&v.0.join("Broken (2020)/Broken (2020).mkv"));

    let repos = FakeRepos::new();
    let cache = Tmp::new("lostcache");
    let tools = Arc::new(tools);
    for (name, kind, root) in [
        ("music", LibraryKind::Music, &t.0),
        ("films", LibraryKind::Movies, &v.0),
    ] {
        engine_domain::LibraryRepo::create(
            &repos,
            engine_domain::NewLibrary {
                name: name.into(),
                kind,
                roots: vec![root.clone()],
                language: None,
                country: None,
                music_enabled: kind == LibraryKind::Music,
                now: 1,
            },
        )
        .unwrap();
    }
    let counted = Arc::new(Counting {
        inner: Arc::clone(&tools),
        calls: std::sync::atomic::AtomicU32::new(0),
    });
    let start = || {
        Scanner::new(
            Repos::from_one(Arc::new(repos.clone())),
            Arc::clone(&tools) as Arc<dyn HeaderProbe>,
            ScanConfig::new(cache.0.clone()),
        )
        .with_thumbnailer(Arc::clone(&counted) as Arc<dyn Thumbnailer>)
    };
    let calls = || counted.calls.swap(0, std::sync::atomic::Ordering::SeqCst);
    let pictures = || -> Vec<std::path::PathBuf> {
        repos
            .all_items()
            .iter()
            .flat_map(|i| ImageRepo::list(&repos, ImageOwner::Item, i.id).unwrap())
            .map(|i| i.path.into())
            .collect()
    };
    for r in start().scan_all() {
        r.unwrap();
    }
    assert_eq!(pictures().len(), 4, "two tracks, two films");
    assert_eq!(calls(), 4);
    // Nothing lost: a new start reads no media file.
    for r in start().scan_all() {
        r.unwrap();
    }
    assert_eq!(calls(), 0, "a normal start makes no picture again");

    std::fs::remove_dir_all(&cache.0).unwrap();
    std::fs::create_dir_all(&cache.0).unwrap();
    // One film can not be read any more (same size and time: the scan sees no change).
    let broken = v.0.join("Broken (2020)/Broken (2020).mkv");
    let meta = std::fs::metadata(&broken).unwrap();
    std::fs::write(&broken, vec![0u8; meta.len() as usize]).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&broken)
        .unwrap()
        .set_modified(meta.modified().unwrap())
        .unwrap();

    let scanner = start();
    for r in scanner.scan_all() {
        r.unwrap();
    }
    let gone: Vec<_> = pictures().into_iter().filter(|p| !p.is_file()).collect();
    assert_eq!(
        gone.len(),
        1,
        "only the unreadable film is without: {gone:?}"
    );
    assert_eq!(calls(), 3, "the shared cover is read from one track only");
    for r in scanner.scan_all() {
        r.unwrap();
    }
    assert_eq!(
        calls(),
        0,
        "the unreadable film is not tried again and again"
    );
}

/// Counts how often a media file is opened for a picture.
struct Counting {
    inner: Arc<FfprobeProbe>,
    calls: std::sync::atomic::AtomicU32,
}

impl Counting {
    fn hit(&self) -> &FfprobeProbe {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        &self.inner
    }
}

impl Thumbnailer for Counting {
    fn thumbnail_at(&self, f: &Path, s: f64) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.hit().thumbnail_at(f, s)
    }
    fn embedded_cover(&self, f: &Path) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.hit().embedded_cover(f)
    }
    fn photo_preview(&self, f: &Path) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.hit().photo_preview(f)
    }
}

/// A tiny m4b with three chapters, made by ffmpeg from an FFMETADATA file.
fn m4b_with_chapters(path: &Path, meta: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        meta,
        ";FFMETADATA1\ntitle=Real Book\nartist=Some Author\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=One\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=1000\nEND=2000\ntitle=Two\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=2000\nEND=3000\ntitle=Three\n",
    )
    .unwrap();
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=330:duration=3")
        .arg("-i")
        .arg(meta)
        .args([
            "-map_metadata",
            "1",
            "-map_chapters",
            "1",
            "-c:a",
            "aac",
            "-f",
            "ipod",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_real_m4b_with_three_chapters_scans_to_three_chapters() {
    let tools = FfprobeProbe::from_path();
    if !tools.available() || Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let t = Tmp::new("m4b");
    let meta = Tmp::new("m4bmeta");
    m4b_with_chapters(
        &t.0.join("Some Author/Real Book/Real Book.m4b"),
        &meta.0.join("chapters.txt"),
    );
    let repos = FakeRepos::new();
    let cache = Tmp::new("m4bcache");
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::new(tools) as Arc<dyn HeaderProbe>,
        ScanConfig::new(cache.0.clone()),
    );
    let lib = engine_domain::LibraryRepo::create(
        &repos,
        engine_domain::NewLibrary {
            name: "Books".into(),
            kind: LibraryKind::Books,
            roots: vec![t.0.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let rep = scanner.scan_library(lib.id).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let books: Vec<_> = repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == ItemKind::AudioBook)
        .collect();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].files.len(), 1);
    let ch = engine_domain::FileRepo::chapters(&repos, books[0].files[0].id).unwrap();
    assert_eq!(ch.len(), 3, "{ch:?}");
}
