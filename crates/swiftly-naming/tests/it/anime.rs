//! Anime naming: S/E plus absolute number, CRC32 and release tags, season-0 specials,
//! `05v2 - Title` and 4-digit absolute numbers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use swiftly_naming::*;

type Facts = (String, Option<u32>, Option<u32>, Option<u32>);

fn show(path: &str) -> ParsedName {
    parse_video(&RelPath::new(path), &NamingContext::new(LibraryKind::Shows))
}

fn facts(path: &str) -> Facts {
    let p = show(path);
    assert_eq!(p.kind, NameKind::Episode, "{path}");
    (p.title, p.season, p.episode, p.abs_ep)
}

fn f(t: &str, s: Option<u32>, e: Option<u32>, a: Option<u32>) -> Facts {
    (t.to_string(), s, e, a)
}

#[test]
fn table() {
    let cases: &[(&str, Facts)] = &[
        // A: S/E stays, the absolute number is stored.
        (
            "Show - S02E05 (105).mkv",
            f("Show", Some(2), Some(5), Some(105)),
        ),
        (
            "Show - S02E05 (105) - Title.mkv",
            f("Show", Some(2), Some(5), Some(105)),
        ),
        (
            "Show - S01E12 (1080p).mkv",
            f("Show", Some(1), Some(12), None),
        ),
        (
            "Show - S01E12 (2019).mkv",
            f("Show", Some(1), Some(12), None),
        ),
        // B: CRC32 and release tags.
        (
            "[Grp] Show - 05 [7620E503].mkv",
            f("Show", None, None, Some(5)),
        ),
        (
            "[Grp] Show - 05 (7620e503).mkv",
            f("Show", None, None, Some(5)),
        ),
        (
            "[Grp] Show - 05 [12345678].mkv",
            f("Show", None, None, Some(5)),
        ),
        (
            "[Grp] Show - 05 [1080p HEVC][7620E503].mkv",
            f("Show", None, None, Some(5)),
        ),
        (
            "[Grp] Show - S01E05 [BD 1080p FLAC][ABCD1234].mkv",
            f("Show", Some(1), Some(5), None),
        ),
        // C: season 0.
        ("Show - OVA 02.mkv", f("Show", Some(0), Some(2), None)),
        (
            "[Grp] Show - OVA2 [7620E503].mkv",
            f("Show", Some(0), Some(2), None),
        ),
        ("Show - OAD 01.mkv", f("Show", Some(0), Some(1), None)),
        ("Show - SP03.mkv", f("Show", Some(0), Some(3), None)),
        ("Show - Special 03.mkv", f("Show", Some(0), Some(3), None)),
        (
            "Show/Season 2/Show - Special 3.mkv",
            f("Show", Some(0), Some(3), None),
        ),
        ("Show NCOP1.mkv", f("Show", Some(0), Some(1), None)),
        (
            "[Grp] Show - NCED 2 [BD 1080p].mkv",
            f("Show", Some(0), Some(2), None),
        ),
        ("Show - OVA.mkv", f("Show", Some(0), None, None)),
        ("Show - OVA 02v2.mkv", f("Show", Some(0), Some(2), None)),
        // E: version tag in front, 4-digit absolute numbers.
        ("Show/05v2 - Title.mkv", f("Show", None, Some(5), None)),
        ("Show/1015 - Title.mkv", f("Show", None, None, Some(1015))),
        (
            "[Grp] Show - 1015v2 [ABCD1234].mkv",
            f("Show", None, None, Some(1015)),
        ),
        ("Show - 1015 - Title.mkv", f("Show", None, None, Some(1015))),
    ];
    for (path, want) in cases {
        assert_eq!(&facts(path), want, "{path}");
    }
}

#[test]
fn titles_survive() {
    let p = show("Show - S02E05 (105) - The Title.mkv");
    assert_eq!(p.episode_title.as_deref(), Some("The Title"));
    let p = show("Show/05v2 - The Title.mkv");
    assert_eq!(p.episode_title.as_deref(), Some("The Title"));
}

#[test]
fn guards_stay() {
    // Resolutions and years are never episodes or seasons.
    let p = show("Show - 1080p.mkv");
    assert_ne!(p.abs_ep, Some(1080));
    let p = show("Show.1920x1080.mkv");
    assert_ne!((p.season, p.episode), (Some(1920), Some(1080)));
    let p = show("Show - S300E01.mkv");
    assert_ne!(p.season, Some(300));
    let p = show("Show - 1080i [ABCD1234].mkv");
    assert_ne!(p.abs_ep, Some(1080));
}

#[test]
fn titles_with_special_words_are_not_specials() {
    let p = show("Special Forces - S01E02.mkv");
    assert_eq!((p.season, p.episode), (Some(1), Some(2)));
    let p = show("Sports Night - S01E02.mkv");
    assert_eq!((p.season, p.episode), (Some(1), Some(2)));
}

#[test]
fn a_bare_special_word_after_a_dash_number_is_title() {
    assert_eq!(
        facts("Show - 05 - OVA Origins.mkv"),
        f("Show", None, None, Some(5))
    );
    assert_eq!(
        show("Show - 05 - OVA Origins.mkv").episode_title.as_deref(),
        Some("OVA Origins")
    );
}
