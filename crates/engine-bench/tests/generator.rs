//! The generator: same seed, same tree; counts match the manifest; 10k finishes in 30 s.
//! Data goes below `CARGO_TARGET_TMPDIR` (the build's target folder), never elsewhere.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use engine_bench::generate::{self, Counts, Expected, GenConfig, Manifest, Size};
use engine_bench::{results, tree};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("engine-bench")
        .join(name);
    // Only ever our own scratch folder below the target dir.
    assert!(dir.starts_with(env!("CARGO_TARGET_TMPDIR")));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    dir
}

fn gen_to(name: &str, size: Size, seed: u64) -> (PathBuf, generate::Plan) {
    let out = scratch(name);
    let plan = generate::plan(GenConfig { size, seed });
    generate::write(&plan, &out).unwrap();
    (out, plan)
}

#[derive(Default)]
struct DiskCounts {
    files: usize,
    dirs: usize,
    media: usize,
    srt: usize,
    nfo: usize,
    jpg: usize,
}

fn walk(dir: &Path, c: &mut DiskCounts) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            c.dirs += 1;
            walk(&path, c);
            continue;
        }
        c.files += 1;
        match path.extension().and_then(|e| e.to_str()).unwrap() {
            "mkv" | "mp4" | "avi" | "flac" | "mp3" => c.media += 1,
            "srt" => c.srt += 1,
            "nfo" => c.nfo += 1,
            "jpg" => c.jpg += 1,
            other => panic!("unexpected extension {other}"),
        }
    }
}

/// Counts from a fresh walk of the disk; the three library roots count as folders, like in the plan.
fn disk_counts(out: &Path) -> DiskCounts {
    let mut c = DiskCounts::default();
    for root in tree::LIBRARY_ROOTS {
        c.dirs += 1;
        walk(&out.join(root), &mut c);
    }
    c
}

#[test]
fn same_seed_same_tree_different_seed_different_tree() {
    let a = generate::plan(GenConfig {
        size: Size::K10,
        seed: 1,
    });
    let b = generate::plan(GenConfig {
        size: Size::K10,
        seed: 1,
    });
    let c = generate::plan(GenConfig {
        size: Size::K10,
        seed: 2,
    });
    assert_eq!(a.manifest, b.manifest);
    assert_eq!(
        a.files.iter().map(|f| &f.path).collect::<Vec<_>>(),
        b.files.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
    assert_ne!(a.manifest.tree_hash, c.manifest.tree_hash);
}

#[test]
fn disk_tree_matches_manifest_and_is_repeatable() {
    let (out1, plan) = gen_to("seed1-a", Size::K10, 1);
    let (out2, _) = gen_to("seed1-b", Size::K10, 1);

    // The hash of what is really on disk equals the planned one, for both runs.
    assert_eq!(tree::hash_dir(&out1).unwrap(), plan.manifest.tree_hash);
    assert_eq!(tree::hash_dir(&out2).unwrap(), plan.manifest.tree_hash);

    // The manifest file round-trips.
    let text = std::fs::read_to_string(out1.join("manifest.json")).unwrap();
    let on_disk: Manifest = serde_json::from_str(&text).unwrap();
    assert_eq!(on_disk, plan.manifest);

    let c: &Counts = &plan.manifest.counts;
    let d = disk_counts(&out1);
    assert_eq!(d.files, c.files);
    assert_eq!(d.dirs, c.dirs);
    assert_eq!(d.media, c.media_files);
    assert_eq!(d.srt, c.subtitle_files);
    assert_eq!(d.nfo, c.nfo_files);
    assert_eq!(d.jpg, c.image_files);
    assert_eq!(d.files, d.media + d.srt + d.nfo + d.jpg);
}

#[test]
fn counts_at_10k() {
    let plan = generate::plan(GenConfig {
        size: Size::K10,
        seed: 1,
    });
    let c = &plan.manifest.counts;
    assert_eq!(c.movies, 6000);
    assert_eq!(c.series, 400);
    assert_eq!(c.episodes, 4000);
    assert_eq!(c.titles, 10_000);
    assert_eq!(c.music_artists, 100);
    assert_eq!(c.music_albums, 300);
    assert_eq!(c.music_tracks, 3000);
    assert_eq!(
        c.media_files,
        c.movie_files + c.extra_files + c.episode_files + c.music_tracks
    );
    assert!(
        c.episode_files < c.episodes,
        "multi-episode files carry more than one episode"
    );
    // Every variety the parser has to handle is present.
    for (name, n) in [
        ("multi version", c.movies_multi_version),
        ("edition", c.movies_with_edition),
        ("extras", c.movies_with_extras),
        ("loose", c.movies_loose),
        ("multi episode", c.episode_files_multi),
        ("special", c.episodes_special),
        ("nfo", c.nfo_files),
        ("subtitle", c.subtitle_files),
        ("image", c.image_files),
    ] {
        assert!(n > 0, "no {name} in the generated library");
    }
    assert_eq!(c.movies_problem_names, 25);
}

#[test]
fn expected_rows_match_the_files() {
    let (out, plan) = gen_to("expected", Size::K10, 7);
    let text = std::fs::read_to_string(out.join("expected.jsonl")).unwrap();
    let rows: Vec<Expected> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows, plan.expected);
    assert_eq!(rows.len(), plan.manifest.counts.media_files);
    let mut episodes = 0;
    let mut movies = std::collections::BTreeSet::new();
    for r in &rows {
        assert!(out.join(&r.path).is_file(), "{} missing", r.path);
        assert_eq!(
            std::fs::metadata(out.join(&r.path)).unwrap().len(),
            0,
            "media must be empty"
        );
        match r.kind.as_str() {
            "episode" => {
                episodes += r.numbers.len();
                assert!(r.season.is_some() && r.series.is_some());
            }
            "movie" => {
                assert!(r.year.is_some());
                movies.insert((r.title.clone(), r.year));
            }
            _ => {}
        }
    }
    assert_eq!(episodes, plan.manifest.counts.episodes);
    assert_eq!(movies.len(), plan.manifest.counts.movies);
}

#[test]
fn problem_names_are_there_and_never_overwrite() {
    let (out, plan) = gen_to("problems", Size::K10, 3);
    for name in [
        "2012 (2009)",
        "1917 (2019)",
        "Se7en (1995)",
        "Amélie (2001)",
    ] {
        // Loose files (3 %) have no folder; the problem names are always foldered or loose, never lost.
        let folder = out.join("movies").join(name).is_dir();
        let loose = std::fs::read_dir(out.join("movies"))
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(name));
        assert!(folder || loose, "{name} missing");
    }
    // A second write into the same folder is refused, nothing is deleted.
    let err = generate::write(&plan, &out).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(out.join("movies").is_dir());
}

#[test]
fn results_writer_writes_header_once_and_appends() {
    let path = scratch("results").join("RESULTS.md");
    let row = results::Row {
        date: "2026-11-30".into(),
        commit: "abc1234".into(),
        machine: "bench-host".into(),
        size: "10k".into(),
        scenario: "scan".into(),
        metric: "searchable | local".into(),
        value: Some(8.25),
        unit: "s".into(),
        p50: Some(8.0),
        p95: Some(9.5),
        limit: "<= 10 s".into(),
        status: results::Status::Pass,
    };
    results::append(&path, std::slice::from_ref(&row)).unwrap();
    results::append(&path, std::slice::from_ref(&row)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.matches("| date (UTC) |").count(), 1);
    assert_eq!(text.matches("| 2026-11-30 | abc1234 |").count(), 2);
    assert!(
        text.contains("searchable \\| local"),
        "pipe in a cell must be escaped"
    );
    assert!(
        text.contains("| 8.0 s | 9.5 s | <= 10 s | pass |"),
        "{text}"
    );
    assert_eq!(results::utc_date(0), "1970-01-01");
    assert_eq!(results::utc_date(1_795_996_800), "2026-11-30");
}

/// 100k: nightly only (`cargo test -p engine-bench -- --ignored`).
#[test]
#[ignore = "nightly: writes about 220k files"]
fn k100_scale_ten() {
    let started = Instant::now();
    let (out, plan) = gen_to("k100", Size::K100, 1);
    assert_eq!(plan.manifest.counts.titles, 100_000);
    assert_eq!(tree::hash_dir(&out).unwrap(), plan.manifest.tree_hash);
    assert!(started.elapsed().as_secs() < 300);
}

#[test]
fn write_refuses_a_non_empty_folder_and_a_symlink_root() {
    let plan = generate::plan(GenConfig {
        size: Size::K10,
        seed: 5,
    });
    // A folder that already holds anything is refused.
    let busy = scratch("busy");
    std::fs::create_dir_all(&busy).unwrap();
    std::fs::write(busy.join("keep.txt"), "x").unwrap();
    let err = generate::write(&plan, &busy).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(busy.join("keep.txt").exists());
    // A symlink as the root is refused, nothing is written through it.
    let real = scratch("symlink-real");
    std::fs::create_dir_all(&real).unwrap();
    let link = scratch("symlink-link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let err = generate::write(&plan, &link).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
}

/// Time budget for 10k generation. Ignored by default: it measures the machine, not the code, and
/// fails on a loaded laptop. Run on the bench host with `-- --ignored`.
#[test]
#[ignore]
fn generation_10k_stays_under_30s() {
    let started = Instant::now();
    let _ = gen_to("budget-10k", Size::K10, 1);
    let took = started.elapsed();
    assert!(took.as_secs() < 30, "10k generation took {took:?}");
}

#[test]
fn template_dir_hardlinks_media_and_keeps_names() {
    use std::os::unix::fs::MetadataExt;
    let tpl = scratch("tpl-src");
    std::fs::create_dir_all(&tpl).unwrap();
    for ext in generate::TEMPLATE_EXTS {
        std::fs::write(tpl.join(format!("template.{ext}")), format!("T-{ext}")).unwrap();
    }
    let plan = generate::plan(GenConfig {
        size: Size::K10,
        seed: 1,
    });
    let plain = scratch("tpl-plain");
    generate::write(&plan, &plain).unwrap();
    let out = scratch("tpl-out");
    generate::write_with(&plan, &out, Some(&tpl)).unwrap();
    let mut linked = 0;
    for f in &plan.files {
        let m = std::fs::metadata(out.join(&f.path)).unwrap();
        let ext = f.path.rsplit_once('.').map_or("", |(_, e)| e);
        if f.content == generate::Content::Empty && generate::TEMPLATE_EXTS.contains(&ext) {
            assert_eq!(
                m.ino(),
                std::fs::metadata(tpl.join(format!("template.{ext}")))
                    .unwrap()
                    .ino()
            );
            linked += 1;
        } else {
            assert_eq!(
                m.len(),
                std::fs::metadata(plain.join(&f.path)).unwrap().len()
            );
        }
    }
    assert!(linked > 1000);
    assert_eq!(
        std::fs::read(out.join("manifest.json")).unwrap(),
        std::fs::read(plain.join("manifest.json")).unwrap()
    );
}
