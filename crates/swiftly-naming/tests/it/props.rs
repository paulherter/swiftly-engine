//! Property tests: the parser never panics, normalisation is idempotent and
//! structured names survive `format` then `parse`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use proptest::prelude::*;
use swiftly_naming::*;

const WORDS: &[&str] = &[
    "Casablanca",
    "Der",
    "Die",
    "Das",
    "Über",
    "Straße",
    "Müller",
    "Jäger",
    "Sonne",
    "Mond",
    "Haus",
    "Garten",
    "Wolf",
    "River",
    "Silent",
    "Dark",
    "Knight",
    "Return",
    "Mission",
    "Heat",
    "Fargo",
    "Alien",
    "Léon",
    "Amélie",
    "Ärzte",
    "Nacht",
    "Fisch",
    "Brücke",
    "King",
    "Ocean",
    "Gold",
    "Storm",
];
const EDITIONS: &[&str] = &[
    "Director's Cut",
    "Extended",
    "Final Cut",
    "Theatrical",
    "IMAX",
];

fn title() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(WORDS), 1..5).prop_map(|w| w.join(" "))
}

fn ctxs() -> [NamingContext; 4] {
    [
        LibraryKind::Movies,
        LibraryKind::Shows,
        LibraryKind::Music,
        LibraryKind::Mixed,
    ]
    .map(NamingContext::new)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn never_panics_on_any_string(s in "\\PC{0,80}") {
        for c in ctxs() {
            let _ = parse_video(&RelPath::new(&s), &c);
        }
        let p = RelPath::new(&s);
        let _ = parse_music(&p);
        let _ = classify_extra(&p, "");
        let _ = classify_extra(&p, &s);
        let _ = external_file(&s, &p);
        let _ = external_file("a", &p);
        let _ = parse_season_dir(&s);
        let _ = parse_season_dir_in(&s, &ctxs()[1]);
        let _ = provider_ids_in(&s);
        let _ = extension_kind(&s);
        let _ = is_ignored_path(&p);
        let _ = normalize_title(&s);
    }

    #[test]
    fn never_panics_on_pathlike_strings(s in "[a-zA-Z0-9 ._()\\[\\]{}/=,'&+~:-]{0,90}") {
        for c in ctxs() {
            let _ = parse_video(&RelPath::new(&s), &c);
        }
        let p = RelPath::new(&s);
        let _ = parse_music(&p);
        let _ = external_file("a b", &p);
        let _ = provider_ids_in(&s);
    }

    #[test]
    fn normalisation_is_idempotent(s in "\\PC{0,60}") {
        let once = normalize_title(&s);
        prop_assert_eq!(normalize_title(&once), once);
    }

    #[test]
    fn normalisation_is_idempotent_on_separators(s in "[a-zA-Z0-9 ._()\\[\\]-]{0,60}") {
        let once = normalize_title(&s);
        prop_assert_eq!(normalize_title(&once), once.clone());
        prop_assert_eq!(once.trim(), once.as_str());
    }

    #[test]
    fn parsed_titles_are_normalised(s in "[a-zA-Z0-9 ._()\\[\\]/-]{0,60}") {
        for c in ctxs() {
            let p = parse_video(&RelPath::new(&s), &c);
            prop_assert_eq!(normalize_title(&p.title), p.title.clone());
        }
    }

    #[test]
    fn movie_round_trip(t in title(), year in prop::option::of(1900u16..2036), ed in prop::option::of(prop::sample::select(EDITIONS)), tmdb in prop::option::of(1u32..9_999_999)) {
        let ids: Vec<(Provider, String)> = tmdb.map(|n| (Provider::Tmdb, n.to_string())).into_iter().collect();
        let name = format!("{}.mkv", format_movie(&t, year, ed, &ids));
        for lib in [LibraryKind::Movies, LibraryKind::Mixed] {
            let p = parse_video(&RelPath::new(&name), &NamingContext::new(lib));
            prop_assert_eq!(&p.title, &t, "name {}", name);
            prop_assert_eq!(p.year, year, "name {}", name);
            prop_assert_eq!(p.edition.as_deref(), ed, "name {}", name);
            prop_assert_eq!(&p.provider_ids, &ids, "name {}", name);
            prop_assert_eq!(p.kind, NameKind::Movie);
        }
    }

    #[test]
    fn episode_round_trip(t in title(), year in prop::option::of(1900u16..2036), season in 0u32..60, ep in 1u32..300, span in prop::option::of(1u32..5)) {
        let end = span.map(|d| ep + d);
        let name = format!("{}.mkv", format_episode(&t, year, season, ep, end));
        for lib in [LibraryKind::Shows, LibraryKind::Mixed] {
            let p = parse_video(&RelPath::new(&name), &NamingContext::new(lib));
            prop_assert_eq!(p.kind, NameKind::Episode, "name {}", name);
            prop_assert_eq!(&p.title, &t, "name {}", name);
            prop_assert_eq!(p.year, year, "name {}", name);
            prop_assert_eq!((p.season, p.episode, p.ep_end), (Some(season), Some(ep), end), "name {}", name);
        }
    }

    #[test]
    fn provider_id_round_trip(n in 1u64..99_999_999_999, imdb in 1u32..99_999_999) {
        let s = format!("Movie [tmdbid-{n}] {{imdb-tt{imdb:07}}}");
        let got = provider_ids_in(&s);
        prop_assert_eq!(got, vec![(Provider::Tmdb, n.to_string()), (Provider::Imdb, format!("tt{imdb:07}"))]);
    }

    #[test]
    fn extras_never_change_the_title(t in title(), year in 1900u16..2036) {
        let base = parse_video(&RelPath::new(format!("{}.mkv", format_movie(&t, Some(year), None, &[]))), &NamingContext::new(LibraryKind::Movies));
        let tr = parse_video(&RelPath::new(format!("{}-trailer.mkv", format_movie(&t, Some(year), None, &[]))), &NamingContext::new(LibraryKind::Movies));
        prop_assert_eq!(tr.extra_kind, Some(ExtraKind::Trailer));
        prop_assert_eq!(tr.title, base.title);
    }
}
