#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Books and audiobooks: folder = book, `CD1`/`CD2` merge, parts, chapters, keys, rename.

use crate::common::*;

use std::path::Path;
use std::sync::Arc;

use engine_domain::{
    FileKind, HeaderProbe, ItemKind, ItemRepo, LibraryKind, ProbeBudget, ProbeError, Tier1Info,
};
use engine_scan::{Repos, ScanConfig, Scanner};
use engine_testkit::FakeRepos;

/// Every file is 60 s long; an `.m4b` carries three chapters.
struct BookProbe;

impl HeaderProbe for BookProbe {
    fn probe(&self, _p: &Path, _b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        Ok(Tier1Info {
            container: "mp3".into(),
            duration_ms: Some(60_000),
            bitrate: None,
            streams: Vec::new(),
            tags: None,
        })
    }

    fn probe_with_chapters(
        &self,
        p: &Path,
        b: ProbeBudget,
    ) -> Result<(Tier1Info, Vec<(i64, Option<String>)>), ProbeError> {
        let marks = if p.extension().is_some_and(|e| e == "m4b") {
            vec![
                (0, Some("Opening".to_owned())),
                (20_000, Some("Middle".to_owned())),
                (40_000, Some("End".to_owned())),
            ]
        } else {
            Vec::new()
        };
        Ok((self.probe(p, b)?, marks))
    }
}

fn scanner(repos: &FakeRepos, cache: &Tmp) -> Scanner {
    let mut cfg = ScanConfig::new(cache.0.clone());
    cfg.walk_threads = 2;
    cfg.probe_threads = 2;
    cfg.stable_interval = std::time::Duration::ZERO;
    Scanner::new(
        Repos::from_one(Arc::new(repos.clone())),
        Arc::new(BookProbe) as Arc<dyn HeaderProbe>,
        cfg,
    )
}

fn chapter_count(repos: &FakeRepos, item: &engine_domain::ItemRow) -> usize {
    item.files
        .iter()
        .map(|f| {
            engine_domain::FileRepo::chapters(repos, f.id)
                .unwrap()
                .len()
        })
        .sum()
}

#[test]
fn a_books_tree_gives_books_audiobooks_parts_and_chapters_and_a_rename_keeps_the_id() {
    let t = Tmp::new("books");
    t.file("Loose Story.epub", b"epub");
    for n in 1..=12 {
        t.file(&format!("Author One/Big Book/track{n}.mp3"), b"mp3");
    }
    t.file("Author One/Big Book/cover.jpg", b"jpg");
    t.file("Author Two/Disc Story/CD1/a.mp3", b"1");
    t.file("Author Two/Disc Story/CD1/b.mp3", b"2");
    t.file("Author Two/Disc Story/CD2/a.mp3", b"3");
    t.file("Author Three/Epic [B08G9PRS1K]/epic.m4b", b"m4b");

    let repos = FakeRepos::new();
    let cache = Tmp::new("bookscache");
    let scanner = scanner(&repos, &cache);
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

    let all = repos.all_items();
    let books: Vec<_> = all.iter().filter(|i| i.kind == ItemKind::Book).collect();
    let audio: Vec<_> = all
        .iter()
        .filter(|i| i.kind == ItemKind::AudioBook)
        .collect();
    assert_eq!(books.len(), 1, "the loose epub");
    assert_eq!(books[0].title, "Loose Story");
    assert_eq!(books[0].files[0].kind, FileKind::Book);
    assert_eq!(
        audio.len(),
        3,
        "{:?}",
        audio.iter().map(|i| &i.title).collect::<Vec<_>>()
    );

    let big = audio.iter().find(|i| i.title == "Big Book").unwrap();
    assert_eq!(big.files.len(), 12, "one item, twelve files");
    let mut parts: Vec<_> = big
        .files
        .iter()
        .map(|f| (f.part_no.unwrap(), f.name.clone()))
        .collect();
    parts.sort();
    assert_eq!(
        parts[1].1, "track2.mp3",
        "natural order: track2 before track10"
    );
    assert_eq!(parts[11].1, "track12.mp3");
    assert_eq!(
        chapter_count(&repos, big),
        12,
        "one mark per file without chapters"
    );
    assert_eq!(big.content_key, "name:book:author one:big book");
    let m = repos.book_meta(big.id).unwrap().unwrap();
    assert_eq!(m.author.as_deref(), Some("Author One"));

    let disc = audio.iter().find(|i| i.title == "Disc Story").unwrap();
    assert_eq!(disc.files.len(), 3, "CD1 and CD2 merge into one book");
    // The part's folder name tells which CD it came from.
    let cd_of = |f: &engine_domain::FileRow| -> String {
        let dir = engine_domain::DirRepo::get(&repos, f.dir_id)
            .unwrap()
            .unwrap();
        dir.path.file_name().unwrap().to_string_lossy().into_owned()
    };
    let at = |n: &str, cd: &str| {
        disc.files
            .iter()
            .any(|f| f.name == n && f.part_no.is_some() && cd_of(f) == cd)
    };
    assert!(at("a.mp3", "CD1") && at("b.mp3", "CD1") && at("a.mp3", "CD2"));
    assert!(!at("b.mp3", "CD2"), "the check can fail");
    let mut nos: Vec<u32> = disc.files.iter().filter_map(|f| f.part_no).collect();
    nos.sort_unstable();
    assert_eq!(nos, [1, 2, 3]);

    let epic = audio.iter().find(|i| i.title == "Epic").unwrap();
    assert_eq!(epic.content_key, "asin:B08G9PRS1K");
    assert_eq!(epic.files.len(), 1);
    assert_eq!(epic.files[0].part_no, None);
    assert_eq!(chapter_count(&repos, epic), 3, "the m4b's own chapters");

    // Rename the folder: the item keeps its id.
    let before = big.id;
    std::fs::rename(
        t.0.join("Author One/Big Book"),
        t.0.join("Author One/Big Book Renamed"),
    )
    .unwrap();
    scanner.scan_library(lib.id).unwrap();
    let again = repos.all_items();
    let renamed = again
        .iter()
        .find(|i| i.kind == ItemKind::AudioBook && i.title == "Big Book Renamed")
        .expect("renamed book");
    assert_eq!(renamed.id, before, "a rename keeps the id");
    assert_eq!(
        again
            .iter()
            .filter(|i| i.kind == ItemKind::AudioBook)
            .count(),
        3,
        "no second item"
    );
}
