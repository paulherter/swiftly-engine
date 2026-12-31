#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The synthetic 10k library (`engine-bench gen`) through the whole pipeline: the counts of
//! `expected.jsonl` must match what the scanner stored.

use crate::common;

use std::collections::BTreeSet;
use std::time::Instant;

use common::*;
use engine_bench::generate::{self, GenConfig, Size};
use engine_domain::{ItemKind, LibraryKind};

// Slow (about 20 s) because the in-memory fake repositories are quadratic; run with
// `cargo test -p engine-scan --test bench_library -- --ignored`.
#[test]
#[ignore = "slow with the fake repositories"]
fn ten_k_library_matches_expected() {
    let plan = generate::plan(GenConfig {
        size: Size::K10,
        seed: 1,
    });
    let t = Tmp::new("bench10k");
    generate::write(&plan, &t.0).unwrap();
    let r = rig();
    let movies = library(&r, LibraryKind::Movies, &[&t.0.join("movies")]);
    let shows = library(&r, LibraryKind::Shows, &[&t.0.join("series")]);
    let music = library(&r, LibraryKind::Music, &[&t.0.join("music")]);

    let started = Instant::now();
    let mut reports = Vec::new();
    for l in [&movies, &shows, &music] {
        let rep = r.scanner.scan_library(l.id).unwrap();
        assert!(
            rep.errors.is_empty(),
            "{:?}",
            &rep.errors[..rep.errors.len().min(5)]
        );
        reports.push(rep);
    }
    let first = started.elapsed();

    // Movies: one item per (title, year, folder); versions and editions are files of it.
    let want_movies: BTreeSet<(String, Option<u16>, String)> = plan
        .expected
        .iter()
        .filter(|e| e.kind == "movie")
        .map(|e| {
            let folder = e.path.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
            (e.title.clone().unwrap(), e.year, folder)
        })
        .collect();
    let got_movies = items(&r, ItemKind::Movie);
    assert_eq!(got_movies.len(), want_movies.len(), "movie items");
    assert_eq!(
        got_movies.len(),
        plan.manifest.counts.movies,
        "manifest movie count"
    );
    let got_titles: BTreeSet<(String, Option<i32>)> = got_movies
        .iter()
        .map(|m| (m.title.trim_end_matches('.').to_owned(), m.year))
        .collect();
    let want_titles: BTreeSet<(String, Option<i32>)> = want_movies
        .iter()
        // swiftly-naming drops a trailing dot ("U.N.C.L.E." -> "U.N.C.L.E"): same title.
        .map(|(t, y, _)| (t.trim_end_matches('.').to_owned(), y.map(i32::from)))
        .collect();
    let only_got: Vec<_> = got_titles.difference(&want_titles).take(8).collect();
    let only_want: Vec<_> = want_titles.difference(&got_titles).take(8).collect();
    assert!(
        only_got.is_empty() && only_want.is_empty(),
        "titles only scanned: {only_got:?}\ntitles only expected: {only_want:?}"
    );

    // Episodes: one item per episode file group; a multi-episode file is one item (first number).
    // (Same series title in two folders with different years are two series, so the title-only
    // key of expected.jsonl would undercount; the manifest's episode_files is the reference.)
    let got_eps = items(&r, ItemKind::Episode);
    assert_eq!(
        got_eps.len(),
        plan.manifest.counts.episode_files,
        "episode items"
    );
    assert_eq!(
        items(&r, ItemKind::Series).len(),
        plan.manifest.counts.series,
        "series"
    );
    assert_eq!(
        items(&r, ItemKind::Season).len(),
        plan.manifest.counts.seasons,
        "seasons"
    );

    // Music.
    assert_eq!(
        items(&r, ItemKind::Artist).len(),
        plan.manifest.counts.music_artists
    );
    assert_eq!(
        items(&r, ItemKind::Album).len(),
        plan.manifest.counts.music_albums
    );
    assert_eq!(
        items(&r, ItemKind::Track).len(),
        plan.manifest.counts.music_tracks
    );

    // Every media file of the manifest is a file row, except extras (not ingested yet).
    let media_rows = r.repos.all_files().len();
    let c = &plan.manifest.counts;
    assert_eq!(media_rows, c.media_files - c.extra_files, "file rows");

    // Rescan: nothing changes, nothing is probed.
    let probes = r.probe.count();
    let started = Instant::now();
    for l in [&movies, &shows, &music] {
        let rep = r.scanner.scan_library(l.id).unwrap();
        assert_eq!(rep.stats.items_added + rep.stats.items_updated, 0);
    }
    assert_eq!(r.probe.count(), probes);
    eprintln!(
        "10k: first scan {first:?} (searchable after {} ms), rescan {:?}",
        reports.iter().map(|r| r.searchable_ms).sum::<u64>(),
        started.elapsed()
    );
}

/// How long newer rules keep a big library busy, with the real database: 100 000 files.
#[test]
#[ignore = "a measurement"]
fn a_big_library_read_again_under_newer_rules() {
    use engine_domain::{ItemQuery, ItemRepo, LibraryRepo, NewLibrary};
    let size = if std::env::var_os("BIG").is_some() {
        Size::K100
    } else {
        Size::K10
    };
    let plan = generate::plan(GenConfig { size, seed: 1 });
    let t = Tmp::new("rules-big");
    generate::write(&plan, &t.0).unwrap();
    let cache = Tmp::new("rules-cache");
    let db = Tmp::new("rules-db");
    let store =
        engine_db::Store::open(&db.0.join("e.db"), engine_db::DbOptions::default()).unwrap();
    let mut cfg = engine_scan::ScanConfig::new(cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    let probe = std::sync::Arc::new(StubProbe::default());
    let scanner = engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(store.clone())),
        std::sync::Arc::<StubProbe>::clone(&probe) as _,
        cfg,
    );
    for (kind, dir) in [
        (LibraryKind::Movies, "movies"),
        (LibraryKind::Shows, "series"),
    ] {
        let lib = LibraryRepo::create(
            &store,
            NewLibrary {
                name: dir.into(),
                kind,
                roots: vec![t.0.join(dir)],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap();
        let ask = || {
            let started = Instant::now();
            let rep = scanner.scan_library(lib.id).unwrap();
            (
                started.elapsed(),
                rep.stats.files_seen,
                rep.stats.items_added,
            )
        };
        let first = ask();
        let same = ask();
        let before = probe.count();
        let count = || {
            let q = ItemQuery {
                library: Some(lib.id),
                limit: 1,
                ..ItemQuery::default()
            };
            ItemRepo::query(&store, &q).unwrap().total
        };
        let items = count();
        LibraryRepo::set_scan_rules(&store, lib.id, 1).unwrap();
        let again = ask();
        println!(
            "MEASURED {dir}: first {first:?}, unchanged {same:?}, newer rules {again:?}, items {items:?}"
        );
        assert_eq!((again.2, probe.count(), count()), (0, before, items));
    }
}
