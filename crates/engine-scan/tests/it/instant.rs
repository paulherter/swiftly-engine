//! INSTANT-1: a finished download or a rename reaches the library through a targeted scan.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_domain::{HeaderProbe, ItemKind, LibraryKind};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::{StubProbe, Tmp, items, library, rig};

#[test]
fn one_new_episode_in_a_big_library_scans_only_its_folder() {
    let r = rig();
    let t = Tmp::new("big");
    // 60 shows x 2 seasons x 10 episodes = 1200 files.
    for s in 0..60 {
        for se in 1..=2 {
            for e in 1..=10 {
                t.file(
                    &format!("Show {s:02} (2001)/Season {se}/Show {s:02} - S{se:02}E{e:02}.mkv"),
                    b"x",
                );
            }
        }
    }
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Episode).len(), 1200);
    let probed = r.probe.count();
    let new = t.file("Show 07 (2001)/Season 2/Show 07 - S02E11.mkv", b"new");
    let reps = r.scanner.scan_paths_ready(&[new]).unwrap();
    assert_eq!(reps.len(), 1);
    assert_eq!(
        reps[0].stats.files_seen, 11,
        "only the folder of the new file was listed"
    );
    assert_eq!(reps[0].stats.items_added, 1);
    assert_eq!(r.probe.count(), probed + 1, "only the new file was probed");
    assert_eq!(items(&r, ItemKind::Episode).len(), 1201);
}

#[test]
fn sonarr_rename_and_move_keep_the_item_ids() {
    let r = rig();
    let t = Tmp::new("sonarr-rename");
    let old1 = t.file("Show (2001)/Season 1/Show - S01E01.mkv", b"aaa");
    let old2 = t.file("Show (2001)/Season 1/Show - S01E02.mkv", b"bbbb");
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let ids = |r: &crate::common::Rig| {
        let mut v: Vec<_> = items(r, ItemKind::Episode)
            .iter()
            .map(|e| (e.id.to_string(), e.files[0].id.to_string()))
            .collect();
        v.sort();
        v
    };
    let before = ids(&r);
    let probed = r.probe.count();
    // Sonarr renames inside the season folder and moves a file to a new season folder name.
    let new1 =
        t.0.join("Show (2001)/Season 1/Show - S01E01 - Pilot [WEBDL-1080p].mkv");
    std::fs::rename(&old1, &new1).unwrap();
    std::fs::create_dir_all(t.0.join("Show (2001)/Season 01")).unwrap();
    let new2 = t.0.join("Show (2001)/Season 01/Show - S01E02 - Two.mkv");
    std::fs::rename(&old2, &new2).unwrap();
    r.scanner
        .scan_paths_ready(&[old1, new1, old2, new2])
        .unwrap();
    assert_eq!(before, ids(&r), "same item ids and same file rows");
    assert_eq!(items(&r, ItemKind::Episode).len(), 2, "no duplicate");
    assert!(
        items(&r, ItemKind::Episode)
            .iter()
            .all(|e| e.missing_since.is_none())
    );
    assert_eq!(
        r.probe.count(),
        probed,
        "a renamed file is not probed again"
    );
}

#[test]
fn a_reported_file_is_ingested_without_the_growth_wait() {
    let r = rig();
    let t = Tmp::new("ready");
    t.file("Old (2000)/Old (2000).mkv", b"x");
    let mut cfg = ScanConfig::new(r.cache.0.clone());
    cfg.stable_window = Duration::from_secs(3600);
    cfg.stable_interval = Duration::from_millis(600);
    let sc = Scanner::new(
        Repos::from_one(Arc::new(r.repos.clone())),
        Arc::<StubProbe>::clone(&r.probe) as Arc<dyn HeaderProbe>,
        cfg,
    );
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    sc.scan_library(lib.id).unwrap();
    let new = t.file("New (2001)/New (2001).mkv", b"1");
    let at = Instant::now();
    sc.scan_paths_ready(std::slice::from_ref(&new)).unwrap();
    assert!(at.elapsed() < Duration::from_millis(500), "no growth wait");
    assert_eq!(items(&r, ItemKind::Movie).len(), 2);
    // The watcher's call still waits and re-checks.
    let new2 = t.file("Newer (2002)/Newer (2002).mkv", b"1");
    let at = Instant::now();
    sc.scan_paths(&[new2]).unwrap();
    assert!(at.elapsed() >= Duration::from_millis(600));
}

#[test]
fn poll_interval_drops_only_while_expecting_on_a_share() {
    let cfg = ScanConfig::new("/x");
    let t0 = Instant::now();
    let mut s = engine_scan::PollSchedule::new(t0);
    let at = |secs| t0 + Duration::from_secs(secs);
    // Quiet: the 300 s safety net, share or not.
    assert!(!s.due(at(299), &cfg, false, true));
    assert!(s.due(at(300), &cfg, false, true));
    // Local disk with working events: a download changes nothing.
    assert!(!s.due(at(31), &cfg, true, false));
    // A share and a download expected: every 30 s.
    assert!(!s.due(at(29), &cfg, true, true));
    assert!(s.due(at(30), &cfg, true, true));
    s.mark(at(30));
    assert!(!s.due(at(59), &cfg, true, true));
    assert!(s.due(at(60), &cfg, true, true));
    // The download is over: back to 300 s from the last mark.
    assert!(!s.due(at(200), &cfg, false, true));
    assert!(s.due(at(330), &cfg, false, true));
}

#[test]
fn by_day_nobody_looks_at_a_share_that_nobody_uses() {
    use std::sync::atomic::{AtomicI64, Ordering};
    let cfg = ScanConfig::new("/x");
    let (t0, ms0) = (Instant::now(), 1_798_700_000_000_i64);
    let at = |secs: u64| t0 + Duration::from_secs(secs);
    let ms = |secs: i64| ms0 + secs * 1000;
    // When somebody was last there.
    let last = Arc::new(AtomicI64::new(0));
    let seen = Arc::clone(&last);
    let used: engine_scan::UsedSince = Arc::new(move |since| seen.load(Ordering::SeqCst) >= since);
    let mut look = engine_scan::DayLook::new(t0, ms(0));
    // Hours without anybody: the share is left alone.
    for secs in (0..36_000).step_by(100) {
        assert!(!look.due(at(secs), &cfg, Some(&used)), "{secs}");
    }
    // Somebody comes: soon after, once.
    last.store(ms(36_010), Ordering::SeqCst);
    assert!(look.due(at(36_040), &cfg, Some(&used)));
    look.mark(at(36_040), ms(36_040), at(36_041));
    last.store(ms(36_200), Ordering::SeqCst);
    assert!(
        !look.due(at(36_900), &cfg, Some(&used)),
        "a quarter of an hour apart"
    );
    assert!(look.due(at(36_941), &cfg, Some(&used)));
    look.mark(at(36_941), ms(36_941), at(36_942));
    // Gone again since.
    for secs in (37_000..70_000).step_by(100) {
        assert!(!look.due(at(secs), &cfg, Some(&used)), "{secs}");
    }
    // Where nobody can say it, it is looked at as often as that.
    assert!(look.due(at(70_000), &cfg, None));
}

#[test]
fn network_mounts_are_found_by_the_longest_mount_point() {
    let mi = "\
22 1 8:1 / / rw - ext4 /dev/sda1 rw
40 22 0:35 / /mnt/nas rw - nfs4 nas:/vol rw
41 40 8:2 / /mnt/nas/local rw - ext4 /dev/sdb1 rw
42 22 0:36 / /mnt/my\\040share rw - cifs //nas/share rw
";
    let on = |p: &str| engine_scan::on_network_mount(mi, std::path::Path::new(p));
    assert!(on("/mnt/nas/Filme"));
    assert!(!on("/mnt/nas/local/Filme"), "a local disk mounted below it");
    assert!(on("/mnt/my share/Serien"));
    assert!(!on("/srv/media"));
    assert!(!on("/mnt/nasty"), "a prefix of the name is not a parent");
}
