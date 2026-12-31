//! What a scan makes up for: files an earlier one left unread, and videos without a picture.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use engine_domain::{Event, EventSink, ItemKind, LibraryKind, ProbeError, ScanState};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::StubProbe;
use crate::keep::World;

/// Makes no picture, and counts how often it was asked for one.
#[derive(Default)]
struct NoFrame(AtomicUsize);
impl engine_media::Thumbnailer for NoFrame {
    fn thumbnail_at(&self, _: &Path, _: f64) -> Result<Vec<u8>, ProbeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ProbeError::Corrupt)
    }
    fn embedded_cover(&self, _: &Path) -> Result<Vec<u8>, ProbeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ProbeError::Corrupt)
    }
}

fn scanner(w: &World, frames: &Arc<NoFrame>) -> Scanner {
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_thumbnailer(Arc::<NoFrame>::clone(frames) as _)
}

fn films(w: &World, n: usize) {
    for i in 0..n {
        w.roots[0].file(&format!("Film {i} (2001)/Film {i} (2001).mkv"), b"x");
    }
}

#[test]
fn one_new_file_does_not_read_the_videos_without_a_picture_again() {
    let w = World::new(LibraryKind::Movies, 1);
    films(&w, 20);
    let frames = Arc::new(NoFrame::default());
    let s = scanner(&w, &frames);
    s.scan_library(w.lib.id).unwrap();
    let asked = || (w.probe.count(), frames.0.load(Ordering::SeqCst));
    assert_eq!(asked(), (20, 20));

    let new = w.roots[0].file("New (2002)/New (2002).mkv", b"yy");
    s.scan_paths(&[new]).unwrap();
    assert_eq!(asked(), (21, 21), "the new file alone");

    // A full scan tries the frame again, without reading the headers once more, and gives up.
    for _ in 0..10 {
        s.scan_library(w.lib.id).unwrap();
    }
    assert_eq!(asked(), (21, 21 + 3 * 21));
}

/// Ends the scan when the probe pass begins, like a restart in the middle of the first one.
struct StopBeforeReading(std::sync::OnceLock<std::sync::Weak<Scanner>>);
impl EventSink for StopBeforeReading {
    fn emit(&self, e: Event) {
        if let Event::ScanProgress {
            state: ScanState::Probing { done: 0, .. },
            ..
        } = e
            && let Some(s) = self.0.get().and_then(std::sync::Weak::upgrade)
        {
            s.cancel();
        }
    }
}

#[test]
fn the_scan_after_a_restart_reads_all_that_was_left() {
    const MANY: usize = 620;
    let w = World::new(LibraryKind::Movies, 1);
    films(&w, MANY);
    let frames = Arc::new(NoFrame::default());
    let stop = Arc::new(StopBeforeReading(std::sync::OnceLock::new()));
    let first = Arc::new(scanner(&w, &frames).with_events(Arc::clone(&stop) as _));
    stop.0.set(Arc::downgrade(&first)).unwrap();
    assert!(first.scan_library(w.lib.id).unwrap().cancelled);
    assert_eq!(w.probe.count(), 0, "stopped before the first file");

    scanner(&w, &frames).scan_library(w.lib.id).unwrap();
    assert_eq!(w.probe.count(), MANY);
    let page = w.live(ItemKind::Movie);
    assert!(page.iter().all(|m| m.files[0].probe_tier > 0));
}

#[test]
fn a_new_song_is_asked_for_its_cover_at_once_and_the_old_ones_are_left_alone() {
    let w = World::new(LibraryKind::Music, 1);
    for n in 1..6 {
        w.roots[0].file(&format!("Artist/Old/0{n} Song.flac"), b"x");
    }
    let frames = Arc::new(NoFrame::default());
    scanner(&w, &frames).scan_library(w.lib.id).unwrap();
    let asked = || frames.0.load(Ordering::SeqCst);
    assert_eq!(asked(), 5);
    // After a restart: only a full scan asks the old ones once more.
    let s = scanner(&w, &frames);
    let new = w.roots[0].file("Artist/New/01 Song.flac", b"yy");
    s.scan_paths(&[new]).unwrap();
    assert_eq!(asked(), 6);
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(asked(), 11);
}
