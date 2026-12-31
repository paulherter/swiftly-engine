//! Hand-written expectations for the rules that matter most. They do not come
//! from the snapshot: they are what the rule table promises.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use swiftly_naming::*;

fn v(lib: LibraryKind, path: &str) -> ParsedName {
    parse_video(&RelPath::new(path), &NamingContext::new(lib))
}
fn movie(path: &str) -> ParsedName {
    v(LibraryKind::Movies, path)
}
fn show(path: &str) -> ParsedName {
    v(LibraryKind::Shows, path)
}
fn mixed(path: &str) -> ParsedName {
    v(LibraryKind::Mixed, path)
}

#[test]
fn movie_title_and_year() {
    let p = movie("The.Matrix.1999.1080p.BluRay.x264-GROUP.mkv");
    assert_eq!((p.title.as_str(), p.year), ("The Matrix", Some(1999)));
    assert_eq!(p.kind, NameKind::Movie);
    assert_eq!(p.confidence, Confidence::Strict);
    let p = movie("Über den Dächern von Nizza (1955).mkv");
    assert_eq!(
        (p.title.as_str(), p.year),
        ("Über den Dächern von Nizza", Some(1955))
    );
    let p = movie("Mr. Robot Movie (2020).mkv");
    assert_eq!(p.title, "Mr. Robot Movie");
}

#[test]
fn movies_whose_title_is_a_year() {
    let p = movie("2012 (2009).mkv");
    assert_eq!((p.title.as_str(), p.year), ("2012", Some(2009)));
    let p = movie("1917.2019.1080p.BluRay.mkv");
    assert_eq!((p.title.as_str(), p.year), ("1917", Some(2019)));
    let p = movie("Blade Runner 2049 (2017).mkv");
    assert_eq!(
        (p.title.as_str(), p.year),
        ("Blade Runner 2049", Some(2017))
    );
    let p = movie("2012.mkv");
    assert_eq!((p.title.as_str(), p.year), ("2012", None));
    let p = movie("300 2006.mkv");
    assert_eq!((p.title.as_str(), p.year), ("300", Some(2006)));
    let p = movie("The Wolf of Wall Street 2001 (2013).mkv");
    assert_eq!(
        (p.title.as_str(), p.year),
        ("The Wolf of Wall Street 2001", Some(2013))
    );
}

#[test]
fn no_year_is_optimistic() {
    let p = movie("Mission Impossible 3.mkv");
    assert_eq!((p.title.as_str(), p.year), ("Mission Impossible 3", None));
    assert_eq!(p.confidence, Confidence::Optimistic);
}

#[test]
fn junk_cuts_the_title() {
    assert_eq!(movie("Some.Movie.1080p.BluRay.mkv").title, "Some Movie");
    assert_eq!(
        movie("Last.Call.for.Nowhere.WEB-DL.1080p.mkv").title,
        "Last Call for Nowhere"
    );
    assert_eq!(movie("Super movie [480p].mp4").title, "Super movie");
    assert_eq!(movie("Charlotte's Web (2006).mkv").title, "Charlotte's Web");
    assert_eq!(
        movie("X-Men Days of Future Past (2014).mkv").title,
        "X-Men Days of Future Past"
    );
}

#[test]
fn editions() {
    let p = movie("Das Boot (1981) Director's Cut.mkv");
    assert_eq!(
        (p.title.as_str(), p.edition.as_deref()),
        ("Das Boot", Some("Director's Cut"))
    );
    let p = movie("Blade Runner (1982) {edition-Final Cut}.mkv");
    assert_eq!(
        (p.title.as_str(), p.edition.as_deref()),
        ("Blade Runner", Some("Final Cut"))
    );
    let p = movie("curse.of.chucky.2013.stv.unrated.multi.1080p.bluray.x264-rough.mkv");
    assert_eq!(
        (p.title.as_str(), p.year, p.edition.as_deref()),
        ("curse of chucky", Some(2013), Some("Unrated"))
    );
}

#[test]
fn parts_and_stacks() {
    let p = movie("Bad Boys (2006) part2.mkv");
    assert_eq!(
        (p.title.as_str(), p.year, p.part),
        ("Bad Boys", Some(2006), Some(2))
    );
    let p = movie("Bad Boys (2006).part1.stv.unrated.multi.1080p.bluray.x264-rough.mkv");
    assert_eq!(p.part, Some(1));
    let p = movie("Bad Boys (2006) parta.mkv");
    assert_eq!(p.part, Some(1));
    // "Part 2" inside the title (before the year) is not a stack part.
    let p = movie("Harry Potter and the Deathly Hallows - Part 2 (2011).mkv");
    assert_eq!(
        (p.part, p.title.as_str()),
        (None, "Harry Potter and the Deathly Hallows - Part 2")
    );
    let p = movie("Gone With The Wind (1939)/CD2/gone.mkv");
    assert_eq!(
        (p.title.as_str(), p.year, p.part),
        ("Gone With The Wind", Some(1939), Some(2))
    );
}

#[test]
fn versions_and_folder_fallback() {
    let p = movie("Movie (2010)/Movie (2010) - 1080p.mkv");
    assert_eq!(
        (p.title.as_str(), p.year, p.version_label.as_deref()),
        ("Movie", Some(2010), Some("1080p"))
    );
    let p = movie("Movie (2010)/Movie (2010).mkv");
    assert_eq!(p.version_label, None);
    let p = movie("Movie (2010)/movie.mkv");
    assert_eq!((p.title.as_str(), p.year), ("Movie", Some(2010)));
    let p = movie("Action/Movie.mkv");
    assert_eq!(p.year, None);
}

#[test]
fn three_d_and_stubs() {
    let p = movie("Super movie.3d.hsbs.mp4");
    assert!(p.is_3d);
    assert_eq!(p.title, "Super movie");
    assert!(!movie("Super movie.mp4").is_3d);
    let p = movie("video.bluray.disc");
    assert_eq!(
        (p.stub, p.file_kind),
        (Some(StubKind::BluRay), FileKind::DiscStub)
    );
    assert_eq!(movie("video.hddvd.disc").stub, Some(StubKind::HdDvd));
}

#[test]
fn extras_and_samples_in_names() {
    let p = movie("Movie (2010)/Movie (2010)-trailer.mp4");
    assert_eq!(
        (p.extra_kind, p.title.as_str()),
        (Some(ExtraKind::Trailer), "Movie")
    );
    assert_eq!(
        movie("Movie (2010)/sample.mkv").extra_kind,
        Some(ExtraKind::Sample)
    );
    assert_eq!(movie("Movie (2010)/Resample test.mkv").extra_kind, None);
    assert_eq!(
        movie("Movie (2010)/Featurettes/Making of.mkv").extra_kind,
        Some(ExtraKind::Featurette)
    );
}

#[test]
fn provider_ids() {
    let p = movie("The Matrix (1999) [imdbid-tt0133093] [tmdbid-603].mkv");
    assert_eq!(p.title, "The Matrix");
    assert_eq!(
        p.provider_ids,
        vec![
            (Provider::Tmdb, "603".to_string()),
            (Provider::Imdb, "tt0133093".to_string())
        ]
    );
    assert_eq!(
        provider_ids_in("x {tmdb-5}"),
        vec![(Provider::Tmdb, "5".to_string())]
    );
    assert_eq!(
        provider_ids_in("x {imdb-TT01}"),
        vec![(Provider::Imdb, "tt01".to_string())]
    );
    assert!(provider_ids_in("Movie [tmdbid-abc]").is_empty());
    assert!(provider_ids_in("Movie [imdbid-123]").is_empty());
    assert!(provider_ids_in("Movie tmdb-5").is_empty());
    assert!(provider_ids_in("Movie [tmdbid-99999999999999999999]").is_empty());
}

#[test]
fn episodes_strict() {
    let p = show("Breaking Bad/Season 1/Breaking Bad - S01E01 - Pilot.mkv");
    assert_eq!(p.kind, NameKind::Episode);
    assert_eq!(
        (p.title.as_str(), p.season, p.episode),
        ("Breaking Bad", Some(1), Some(1))
    );
    assert_eq!(p.episode_title.as_deref(), Some("Pilot"));
    assert_eq!(p.confidence, Confidence::Strict);
    let p = show("The Walking Dead 4x01.mp4");
    assert_eq!(
        (p.title.as_str(), p.season, p.episode),
        ("The Walking Dead", Some(4), Some(1))
    );
    let p = show("Running Man/Running Man S2017E368.mkv");
    assert_eq!((p.season, p.episode), (Some(2017), Some(368)));
    let p = show("anything_s01.e02.mp4");
    assert_eq!(
        (p.title.as_str(), p.season, p.episode),
        ("anything", Some(1), Some(2))
    );
    let p = show("Show Name - Season 1 Episode 5.mkv");
    assert_eq!((p.season, p.episode), (Some(1), Some(5)));
    let p = show("Show/Season 1/Show - ep05.mkv");
    assert_eq!((p.season, p.episode), (Some(1), Some(5)));
}

#[test]
fn episodes_from_the_series_folder() {
    let p = show("The Grand Tour (2016)/Season 1/S01E01 The Holy Trinity.mkv");
    assert_eq!(
        (p.title.as_str(), p.year, p.episode),
        ("The Grand Tour", Some(2016), Some(1))
    );
    assert_eq!(p.episode_title.as_deref(), Some("The Holy Trinity"));
}

#[test]
fn multi_episode() {
    let p = show("Season 1/Elementary - S01E23-E24-E26 - The Woman.mp4");
    assert_eq!(
        (p.season, p.episode, p.ep_end),
        (Some(1), Some(23), Some(26))
    );
    let p = show("Show/Season 1/Show S01E01E02.mkv");
    assert_eq!((p.episode, p.ep_end), (Some(1), Some(2)));
    let p = show("Season 2/Elementary - 02x03-04-15 - Ep Name.mp4");
    assert_eq!(
        (p.season, p.episode, p.ep_end),
        (Some(2), Some(3), Some(15))
    );
    let p = show("Show/Season 1/Show S01E05 - 1080p.mkv");
    assert_eq!((p.episode, p.ep_end), (Some(5), None));
}

#[test]
fn dates() {
    let p = show("anything_1996.11.14.mp4");
    assert_eq!(
        p.air_date,
        Some(AirDate {
            year: 1996,
            month: 11,
            day: 14
        })
    );
    assert_eq!((p.title.as_str(), p.episode), ("anything", None));
    let p = show("anything_14.11.1996.mp4");
    assert_eq!(
        p.air_date,
        Some(AirDate {
            year: 1996,
            month: 11,
            day: 14
        })
    );
    assert_eq!(show("Tagesschau/Tagesschau 2024-02-30.mkv").air_date, None);
    assert_eq!(
        show("Tagesschau/Tagesschau 2024-02-29.mkv").air_date,
        Some(AirDate {
            year: 2024,
            month: 2,
            day: 29
        })
    );
    assert_eq!(show("Tagesschau/Tagesschau 2023-02-29.mkv").air_date, None);
}

#[test]
fn absolute_numbering() {
    let p = show("[HorribleSubs] Made in Abyss - 13 [720p].mkv");
    assert_eq!(
        (p.title.as_str(), p.abs_ep, p.season, p.episode),
        ("Made in Abyss", Some(13), None, None)
    );
    let p = show("Season 2/[HorribleSubs] Hunter X Hunter - 136[720p].mkv");
    assert_eq!((p.season, p.episode, p.abs_ep), (Some(2), Some(136), None));
    let p = show("Case Closed (1996-2007)/Case Closed - 317.mkv");
    assert_eq!(p.abs_ep, Some(317));
}

#[test]
fn optimistic_rules_only_where_allowed() {
    let p = show("Show/Season 1/05.mkv");
    assert_eq!(
        (p.season, p.episode, p.confidence),
        (Some(1), Some(5), Confidence::Optimistic)
    );
    // Mixed library without a season folder: a bare number is not an episode.
    assert_eq!(mixed("Shows/Breaking Bad/05.mkv").kind, NameKind::Movie);
    // With a season folder it is.
    assert_eq!(
        mixed("Shows/Breaking Bad/Season 1/05.mkv").kind,
        NameKind::Episode
    );
    // A movie with a number in the name stays a movie in an untyped library.
    let p = mixed("Blade Runner 2049.mkv");
    assert_eq!(
        (p.kind, p.title.as_str()),
        (NameKind::Movie, "Blade Runner 2049")
    );
    // Movie libraries never produce episodes.
    assert_eq!(movie("Movie S01E01.mkv").kind, NameKind::Movie);
    // Release names must not read the codec as an episode.
    assert_eq!(
        show("Show.Name.S03.1080p.WEB-DL/Show.Name.S03E05.1080p.WEB-DL.mkv").episode,
        Some(5)
    );
}

#[test]
fn season_folders() {
    let s = |n: &str| parse_season_dir(n).map(|i| (i.number, i.kind));
    assert_eq!(s("Season 1"), Some((1, SeasonKind::Regular)));
    assert_eq!(s("Staffel 03"), Some((3, SeasonKind::Regular)));
    assert_eq!(s("S01"), Some((1, SeasonKind::Regular)));
    assert_eq!(s("2nd Season"), Some((2, SeasonKind::Regular)));
    assert_eq!(s("Season 2009"), Some((2009, SeasonKind::Regular)));
    assert_eq!(s("Specials"), Some((0, SeasonKind::Specials)));
    assert_eq!(s("S01E01"), None);
    assert_eq!(s("2"), None);
    assert_eq!(s("1999"), None);
    assert_eq!(s("Seasoning 3"), None);
    let shows = NamingContext::new(LibraryKind::Shows);
    assert_eq!(parse_season_dir_in("2", &shows).map(|i| i.number), Some(2));
    assert_eq!(parse_season_dir_in("1999", &shows), None);
}

#[test]
fn extra_classification() {
    let c = |p: &str| classify_extra(&RelPath::new(p), "");
    assert_eq!(c("300-trailer.mp4"), Some(ExtraKind::Trailer));
    assert_eq!(c("300 - trailer.mp4"), Some(ExtraKind::Trailer));
    assert_eq!(c("trailer2.mp4"), Some(ExtraKind::Trailer));
    assert_eq!(c("stuff trailerthings.mkv"), None);
    assert_eq!(c("theme.mp3"), Some(ExtraKind::ThemeSong));
    assert_eq!(
        c("Movie/Behind The Scenes/a.mkv"),
        Some(ExtraKind::BehindTheScenes)
    );
    assert_eq!(c("Movie/Extras/poster.jpg"), None);
    // The library root itself is never an extras folder.
    assert_eq!(
        classify_extra(&RelPath::new("Extras/Movie/a.mkv"), "Extras"),
        None
    );
    assert_eq!(
        classify_extra(&RelPath::new("Extras/Movie/a.mkv"), ""),
        Some(ExtraKind::Other)
    );
}

#[test]
fn external_files() {
    let f = |stem: &str, p: &str| external_file(stem, &RelPath::new(p));
    let e = f("Movie", "Movie.en.forced.srt").expect("subtitle");
    assert_eq!(
        (e.kind, e.lang.as_deref(), e.forced, e.hi, e.default),
        (ExternalKind::Subtitle, Some("en"), true, false, false)
    );
    let e = f("Movie", "Movie.eng.default.srt").expect("subtitle");
    assert_eq!((e.lang.as_deref(), e.default), (Some("en"), true));
    // `hi` is hearing impaired when a language is present, Hindi when alone.
    let e = f("Movie", "Movie.hi.en.srt").expect("subtitle");
    assert_eq!((e.lang.as_deref(), e.hi), (Some("en"), true));
    let e = f("Movie", "Movie.hi.srt").expect("subtitle");
    assert_eq!((e.lang.as_deref(), e.hi), (Some("hi"), false));
    let e = f("Movie", "Movie.Commentary.en.srt").expect("subtitle");
    assert_eq!(e.title.as_deref(), Some("Commentary"));
    assert!(f("Movie", "Other.en.srt").is_none());
    assert!(f("Movie", "Movie.en.nfo").is_none());
    assert_eq!(
        f("Movie", "Subs/Movie.en.srt").map(|e| e.kind),
        Some(ExternalKind::Subtitle)
    );
    assert_eq!(
        f("Movie", "Movie.de.aac").map(|e| e.kind),
        Some(ExternalKind::Audio)
    );
    assert_eq!(
        f("Movie", "Movie.lrc").map(|e| e.kind),
        Some(ExternalKind::Lyrics)
    );
}

#[test]
fn extensions() {
    assert_eq!(extension_kind("MKV"), FileKind::Video);
    assert_eq!(extension_kind(".mp4"), FileKind::Video);
    assert_eq!(extension_kind("ts"), FileKind::MaybeVideo);
    assert_eq!(extension_kind("flac"), FileKind::Audio);
    assert_eq!(extension_kind("srt"), FileKind::Subtitle);
    assert_eq!(extension_kind("iso"), FileKind::DiscImage);
    assert_eq!(extension_kind("exe"), FileKind::Other);
}

#[test]
fn music() {
    let m = parse_music(&RelPath::new(
        "Pink Floyd/The Wall (1979)/CD2/03 - Hey You.flac",
    ));
    assert_eq!(m.artist.as_deref(), Some("Pink Floyd"));
    assert_eq!(m.album.as_deref(), Some("The Wall"));
    assert_eq!(
        (m.album_year, m.disc, m.track, m.title.as_str()),
        (Some(1979), Some(2), Some(3), "Hey You")
    );
    let m = parse_music(&RelPath::new("Pink Floyd/The Wall/2-03 - Hey You.flac"));
    assert_eq!(
        (m.disc, m.track, m.title.as_str()),
        (Some(2), Some(3), "Hey You")
    );
    let m = parse_music(&RelPath::new("Michael Jackson/[1987] Bad/01_Bad.mp3"));
    assert_eq!(
        (m.album.as_deref(), m.album_year, m.track, m.title.as_str()),
        (Some("Bad"), Some(1987), Some(1), "Bad")
    );
    let m = parse_music(&RelPath::new("Artist/Album/1999.mp3"));
    assert_eq!((m.track, m.title.as_str()), (None, "1999"));
}

#[test]
fn ignore_globs() {
    assert!(is_ignored_path(&RelPath::new("Movie/metadata/a.nfo")));
    assert!(is_ignored_path(&RelPath::new("Movie/.DS_Store")));
    assert!(is_ignored_path(&RelPath::new("@eaDir/x/a.jpg")));
    assert!(!is_ignored_path(&RelPath::new("Movie/Subs/Movie.en.srt")));
    assert!(!is_ignored_path(&RelPath::new("Movie/Movie.mkv")));
}

#[test]
fn rule_version_is_set() {
    assert_eq!(RULE_VERSION, 1);
}

#[test]
fn language_words_before_year_stay_in_title() {
    for (path, title, year) in [
        (
            "The English Patient (1996).mkv",
            "The English Patient",
            1996,
        ),
        (
            "The.German.Doctor.2013.1080p.mkv",
            "The German Doctor",
            2013,
        ),
        (
            "The French Dispatch (2021).mkv",
            "The French Dispatch",
            2021,
        ),
        (
            "The Limited Series Movie (2010).mkv",
            "The Limited Series Movie",
            2010,
        ),
    ] {
        let p = movie(path);
        assert_eq!((p.title.as_str(), p.year), (title, Some(year)), "{path}");
    }
}

#[test]
fn glued_digits_in_season_folder() {
    let p = show("Show/Season 8/Show 0807.mkv");
    assert_eq!((p.season, p.episode), (Some(8), Some(7)));
    let p = show("Show 1080.mkv");
    assert_ne!((p.season, p.episode), (Some(10), Some(80)));
    for n in ["1080", "2160", "4320", "0720"] {
        let p = show(&format!("Show {n}.mkv"));
        assert_ne!(p.kind, NameKind::Episode, "{n}");
    }
}

#[test]
fn music_three_digit_numbers() {
    let m = |p: &str| parse_music(&RelPath::new(p));
    let r = m("Artist/Album/100 Years.flac");
    assert_eq!(
        (r.title.as_str(), r.track, r.disc),
        ("100 Years", None, None)
    );
    let r = m("Artist/Album/Disc 2/105 Strange.flac");
    assert_eq!((r.disc, r.track), (Some(2), Some(105)));
    let r = m("Artist/Album/205 Song.flac");
    assert_eq!((r.disc, r.track), (Some(2), Some(5)));
}

#[test]
fn huge_names_return_quickly() {
    use std::time::Instant;
    let big = "Some.Show.S01E01.".repeat(300_000 / 17);
    let start = Instant::now();
    for path in [
        format!("{big}.mkv"),
        format!("Dir/{}.mkv", "a b ".repeat(75_000)),
        format!("{}.mkv", "1".repeat(300_000)),
        format!(
            "Artist/{}/01 {}.flac",
            "x".repeat(300_000),
            "y ".repeat(150_000)
        ),
        format!("{}(2020).mkv", "[".repeat(300_000)),
    ] {
        for lib in [LibraryKind::Movies, LibraryKind::Shows, LibraryKind::Mixed] {
            let _ = parse_video(&RelPath::new(&path), &NamingContext::new(lib));
        }
        let _ = parse_music(&RelPath::new(&path));
        let _ = classify_extra(&RelPath::new(&path), "");
        let _ = is_ignored_path(&RelPath::new(&path));
        let _ = parse_season_dir(&path);
        let _ = provider_ids_in(&path);
        let _ = external_file(&path, &RelPath::new(&path));
    }
    // A quadratic parse of these 300k-char names takes minutes; 1 s keeps that guard while a
    // debug build on a busy shared machine no longer trips it (it took > 50 ms there).
    assert!(
        start.elapsed().as_millis() < 1000,
        "took {:?}",
        start.elapsed()
    );
}

#[test]
fn anime_bracket_episode_numbers() {
    let p =
        show("[VCB-Studio] Re Zero kara Hajimeru Isekai Seikatsu [21][Ma10p_1080p][x265_flac].mkv");
    assert_eq!(p.title, "Re Zero kara Hajimeru Isekai Seikatsu");
    assert_eq!(p.abs_ep, Some(21));
    let p =
        show("[CASO&Sumisora][Oda_Nobuna_no_Yabou][04][BDRIP][1920x1080][x264_AAC][7620E503].mp4");
    assert_eq!(
        (p.title.as_str(), p.abs_ep),
        ("Oda Nobuna no Yabou", Some(4))
    );
    // A bare title in brackets is not an episode.
    assert_eq!(movie("[rec].mkv").title, "[rec]");
}

#[test]
fn both_numbers_of_a_double_episode_are_read() {
    let p = show("Show/Season 1/Show - S01E04+E05.mkv");
    assert_eq!((p.episode, p.ep_end), (Some(4), Some(5)));
    assert_eq!(p.episode_title, None);
    let p = show("Show/Season 01/Show - 01-02.mkv");
    assert_eq!((p.season, p.episode, p.ep_end), (Some(1), Some(1), Some(2)));
    let p = show("Show/Show - 01-02 [1080p].mkv");
    assert_eq!((p.abs_ep, p.ep_end), (Some(1), Some(2)));
    // A year, a date or a number that goes down is no second episode.
    assert_eq!(show("Show/Season 1/Show - 05-2019.mkv").ep_end, None);
    assert_eq!(show("Show/Season 1/Show - 05-03.mkv").ep_end, None);
}

#[test]
fn the_word_for_episode_is_no_name_of_a_show() {
    let p = show("The Show/Season 1/Folge 5.mkv");
    assert_eq!((p.title.as_str(), p.episode), ("The Show", Some(5)));
    let p = show("Episodes/Season 1/Episodes 05.mkv");
    assert_eq!(p.title, "Episodes");
}

#[test]
fn a_season_folder_may_carry_release_words() {
    let of = |d: &str| parse_season_dir(d).map(|s| s.number);
    assert_eq!(of("Season 1 Remux"), Some(1));
    assert_eq!(of("Staffel 02 1080p BluRay"), Some(2));
    assert_eq!(of("S03 2160p WEB-DL"), Some(3));
    assert_eq!(of("Series 7 The Contenders"), None);
    let p = show("The Show/Season 1 Remux/01. Pilot.mkv");
    assert_eq!((p.title.as_str(), p.season), ("The Show", Some(1)));
}
