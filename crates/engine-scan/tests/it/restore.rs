#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A lost picture that is made again: its tag stands for the file it is made from now, since
//! browsers keep what they got under a tag for a year.

use std::path::Path;
use std::sync::Arc;

use engine_domain::{HeaderProbe, ImageOwner, ImageRepo, ItemKind, LibraryKind, ProbeError};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::{Rig, Tmp, items, library, rig};

/// The "frame" of a video is what stands in the file.
struct Whole;
impl engine_media::Thumbnailer for Whole {
    fn thumbnail_at(&self, f: &Path, _s: f64) -> Result<Vec<u8>, ProbeError> {
        std::fs::read(f).map_err(|_| ProbeError::Unsupported)
    }
}

fn start(r: &Rig) -> Scanner {
    let mut cfg = ScanConfig::new(r.cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    Scanner::new(
        Repos::from_one(Arc::new(r.repos.clone())),
        Arc::clone(&r.probe) as Arc<dyn HeaderProbe>,
        cfg,
    )
    .with_thumbnailer(Arc::new(Whole))
}

/// Tag, change number and picture of the only film.
fn film(r: &Rig) -> (String, u64, Vec<u8>) {
    let film = items(r, ItemKind::Movie).remove(0);
    let still = ImageRepo::list(&r.repos, ImageOwner::Item, film.id)
        .unwrap()
        .remove(0);
    let bytes = std::fs::read(&still.path).unwrap_or_default();
    (still.tag, film.rev, bytes)
}

fn scan(s: &Scanner) {
    for l in s.scan_all() {
        l.unwrap();
    }
}

fn empty_cache(r: &Rig) {
    std::fs::remove_dir_all(r.cache.0.join("thumbs")).unwrap();
}

#[test]
fn a_still_made_again_from_a_replaced_video_has_a_new_tag() {
    const FILM: &str = "Kept (2019)/Kept (2019).mkv";
    // The start looks for lost pictures before it scans, or a scan came first.
    for scan_first in [false, true] {
        let (r, t) = (rig(), Tmp::new("replaced"));
        t.file(FILM, b"the old video");
        library(&r, LibraryKind::Movies, &[&t.0]);
        scan(&start(&r));
        let old = film(&r);
        assert_eq!(old.2, b"the old video");

        t.file(FILM, b"another, longer video");
        if scan_first {
            scan(&start(&r));
            assert_eq!(film(&r).0, old.0, "still the old picture");
        }
        let before = film(&r).1;
        empty_cache(&r);
        let s = start(&r);
        s.restore_pictures();
        let new = film(&r);
        assert_eq!(new.2, b"another, longer video");
        assert_ne!(new.0, old.0, "scan first: {scan_first}");
        assert!(new.1 > before, "clients hear of the new tag");

        scan(&s);
        scan(&start(&r));
        assert_eq!(film(&r).0, new.0, "and it stays");
    }
}

#[test]
fn a_still_made_again_from_the_same_video_keeps_its_tag() {
    let (r, t) = (rig(), Tmp::new("samevideo"));
    t.file("Kept (2019)/Kept (2019).mkv", b"the video");
    library(&r, LibraryKind::Movies, &[&t.0]);
    scan(&start(&r));
    let old = film(&r);
    empty_cache(&r);
    start(&r).restore_pictures();
    assert_eq!(film(&r), old);
}
