//! Golden corpus: `tests/corpus.txt` is `kind<TAB>argument` per line, the
//! parsed output of every line is one insta snapshot. A rule change shows up
//! as a snapshot diff and goes into its own commit.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use swiftly_naming::*;

fn lib(kind: &str) -> Option<LibraryKind> {
    match kind {
        "movies" => Some(LibraryKind::Movies),
        "shows" => Some(LibraryKind::Shows),
        "mixed" => Some(LibraryKind::Mixed),
        _ => None,
    }
}

fn render(kind: &str, arg: &str) -> String {
    if let Some(l) = lib(kind) {
        return parse_video(&RelPath::new(arg), &NamingContext::new(l)).to_line();
    }
    match kind {
        "music" => parse_music(&RelPath::new(arg)).to_line(),
        "extra" => format!("{:?}", classify_extra(&RelPath::new(arg), "")),
        "external" => {
            let (stem, side) = arg.split_once('|').expect("external needs stem|sidecar");
            format!("{:?}", external_file(stem, &RelPath::new(side)))
        }
        "season" => format!("{:?}", parse_season_dir(arg)),
        "seasonn" => format!(
            "{:?}",
            parse_season_dir_in(arg, &NamingContext::new(LibraryKind::Shows))
        ),
        "ids" => format!("{:?}", provider_ids_in(arg)),
        "ext" => format!("{:?}", extension_kind(arg)),
        "ignore" => format!("{}", is_ignored_path(&RelPath::new(arg))),
        other => panic!("unknown corpus kind {other}"),
    }
}

fn corpus() -> Vec<(String, String)> {
    include_str!("../corpus.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let (k, a) = l
                .split_once('\t')
                .unwrap_or_else(|| panic!("no TAB in {l:?}"));
            (k.to_string(), a.to_string())
        })
        .collect()
}

#[test]
fn corpus_has_at_least_300_names() {
    assert!(corpus().len() >= 300, "corpus has {} lines", corpus().len());
}

#[test]
fn corpus_snapshot() {
    let mut out = String::new();
    for (k, a) in corpus() {
        out.push_str(&format!("{k}\t{a}\n    => {}\n", render(&k, &a)));
    }
    insta::assert_snapshot!(out);
}
