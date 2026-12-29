#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Differential test: the import report of the fixture Jellyfin database must stay byte-identical
//! across refactors. Set `UPDATE_GOLDEN=1` to re-record (a separate commit with a reason).
use crate::common;

use common::*;
use engine_import::{Options, run};

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

fn check(name: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap();
    assert_eq!(actual, want, "report differs from golden {name}");
}

#[test]
fn jellyfin_reports_match_golden() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    read_through(&w.store);
    let dry = run(&w.store, &jf.path, &opts(true)).unwrap();
    check(
        "jellyfin-dry.json",
        &serde_json::to_string_pretty(&dry).unwrap(),
    );
    let first = run(&w.store, &jf.path, &opts(false)).unwrap();
    check(
        "jellyfin-first.json",
        &serde_json::to_string_pretty(&first).unwrap(),
    );
    let second = run(&w.store, &jf.path, &opts(false)).unwrap();
    check(
        "jellyfin-second.json",
        &serde_json::to_string_pretty(&second).unwrap(),
    );
}
