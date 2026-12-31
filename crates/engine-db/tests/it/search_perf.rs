//! How long the title search takes in a collection of 100 000 titles. `#[ignore]` (timing depends on
//! the machine): run it on a quiet machine, built with `--release`, with
//! `cargo test --release --locked -p engine-db --test it search_perf -- --ignored --nocapture`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use engine_db::{DbOptions, Store};
use engine_domain::search_text::TitleSearch;
use engine_domain::{
    Confidence, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary,
};

const WORDS: [&str; 20] = [
    "Silent", "River", "Golden", "Night", "Broken", "Empire", "Winter", "Garden", "Last", "Letter",
    "Hidden", "Island", "Crimson", "Tide", "Paper", "Moon", "Distant", "Thunder", "Glass",
    "Harbor",
];

fn title(n: usize) -> String {
    let w = |by: usize| WORDS[(n / by) % WORDS.len()];
    format!("{} {} {} {n}", w(1), w(20), w(400))
}

#[test]
#[ignore = "timing; run on a quiet machine"]
fn a_search_among_100_000_titles() {
    let tmp = tempfile::tempdir().unwrap();
    let st = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
    let new = NewLibrary {
        name: "m".into(),
        kind: LibraryKind::Movies,
        roots: vec![PathBuf::from("/m")],
        language: None,
        country: None,
        music_enabled: false,
        now: 1,
    };
    let lib = LibraryRepo::create(&st, new).unwrap().id;
    // Songs without files: their guest is still looked up one by one.
    let kinds = [ItemKind::Movie, ItemKind::Track];
    let all: Vec<usize> = (0..100_000).collect();
    for some in all.chunks(2_000) {
        let batch = some
            .iter()
            .map(|n| ItemUpsert {
                library: lib,
                kind: kinds[(n / 8_000) % 2],
                parent: None,
                existing: None,
                logical_key: format!("k{n}"),
                content_key: format!("c{n}"),
                title: title(*n),
                original_title: None,
                sort_title: title(*n).to_lowercase(),
                year: None,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![],
            })
            .collect();
        ItemRepo::upsert_batch(&st, batch).unwrap();
    }
    st.db()
        .write_blocking(|tx| {
            // Descriptions as long as real ones: the index holds them too.
            let text = "A long description of what happens in it. ".repeat(12);
            let done = tx.conn().execute("UPDATE item SET overview = ?1", [text]);
            done.map(|_| ()).map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    for (what, typed, typos, most) in [
        ("one letter", "s", false, 1_000),
        ("two letters", "si", false, 1_000),
        ("a word", "crimson", false, 1_000),
        ("a misspelled word", "crimsen", true, 2_000),
    ] {
        for kind in kinds {
            let search = TitleSearch::new(typed);
            let (mut best, mut hits) = (Duration::MAX, 0);
            for _ in 0..3 {
                let from = Instant::now();
                let rows = ItemRepo::titles_like(&st, &[kind], &search.scope(typos)).unwrap();
                hits = rows
                    .iter()
                    .filter(|r| search.closeness(r, typos).is_some())
                    .count();
                best = best.min(from.elapsed());
            }
            println!("{what}, {kind}: {hits} hits, {} ms", best.as_millis());
            assert!(hits > 0, "{what}, {kind}");
            assert!(
                best < Duration::from_millis(most),
                "{what}, {kind}: {best:?}"
            );
        }
    }
}
