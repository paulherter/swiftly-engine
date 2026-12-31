//! What a scan has read does not stay in the memory of the system.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use engine_domain::{HeaderProbe, LibraryKind, ProbeBudget, ProbeError, Tier1Info};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::{library, rig};

/// Reads the whole file, as ffprobe reads its head.
struct Reads;
impl HeaderProbe for Reads {
    fn probe(&self, path: &Path, _: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        std::fs::read(path).map_err(|_| ProbeError::Io)?;
        assert!(kept(path) > 0, "the file is read now");
        Ok(Tier1Info {
            container: "mkv".into(),
            duration_ms: Some(60_000),
            bitrate: None,
            streams: Vec::new(),
            tags: None,
        })
    }
    fn probe_with_chapters(
        &self,
        path: &Path,
        budget: ProbeBudget,
    ) -> Result<(Tier1Info, engine_domain::ports::ChapterMarks), ProbeError> {
        Ok((self.probe(path, budget)?, Vec::new()))
    }
}

/// How many bytes of the file the system holds in memory.
fn kept(file: &Path) -> u64 {
    let out = Command::new("fincore")
        .args(["-b", "-n", "-o", "RES"])
        .arg(file)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim().parse().unwrap()
}

/// A folder on a real disk: files in a memory file system can not be let go.
struct OnDisk(PathBuf);
impl OnDisk {
    fn file(&self, rel: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, vec![7; 1 << 20]).unwrap();
        std::fs::File::open(&p).unwrap().sync_all().unwrap();
        p
    }
}
impl Drop for OnDisk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn what_a_scan_read_does_not_stay_in_memory() {
    if !cfg!(target_os = "linux") || Command::new("fincore").arg("-V").output().is_err() {
        eprintln!("skipped: no fincore here");
        return;
    }
    let r = rig();
    let films = OnDisk(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("forget-films-{}", std::process::id())),
    );
    let songs = OnDisk(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("forget-songs-{}", std::process::id())),
    );
    let film = films.file("Heat (1995)/Heat (1995).mkv");
    let song = songs.file("Artist/Album/01 Song.flac");
    library(&r, LibraryKind::Movies, &[&films.0]);
    library(&r, LibraryKind::Music, &[&songs.0]);
    let mut cfg = ScanConfig::new(r.cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    let s = Scanner::new(
        Repos::from_one(Arc::new(r.repos.clone())),
        Arc::new(Reads),
        cfg,
    );
    for rep in s.scan_all() {
        assert_eq!(rep.unwrap().stats.unreadable, 0);
    }
    assert_eq!((kept(&film), kept(&song)), (0, 0));
}
