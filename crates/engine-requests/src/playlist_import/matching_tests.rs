use super::*;
use engine_domain::playlist_import::LibrarySong;

fn id(n: usize) -> Id {
    let mut b = [0_u8; 16];
    b[8..].copy_from_slice(&(n as u64).to_be_bytes());
    Id::from_bytes(b)
}

fn track(n: usize, artist: &str, title: &str, album: &str, secs: u64) -> LibrarySong {
    LibrarySong {
        id: id(n),
        content_key: format!("k{n}"),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        album_artist: artist.into(),
        artist_item: Some(id(1_000_000
            + artist
                .to_lowercase()
                .bytes()
                .map(usize::from)
                .sum::<usize>())),
        duration_ms: (secs > 0).then_some(secs * 1000),
        isrc: None,
        recording: None,
    }
}

fn want(artist: &str, title: &str, album: &str, secs: u64) -> WantedSong {
    WantedSong {
        title: title.into(),
        artist: artist.replace(';', ", "),
        artists: artist
            .split(';')
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect(),
        album: album.into(),
        isrc: None,
        duration_ms: (secs > 0).then_some(secs * 1000),
    }
}

fn find(l: &[LibrarySong], w: &WantedSong) -> Found {
    Shelf::new(l.to_vec()).find(w, None, &|_| true)
}

const SURE: Found = Found::Sure(0);

#[test]
fn another_spelling_is_the_same_song() {
    for (have, artist, title) in [
        (("Ben", "Lied"), "Ben", "Lied (feat. Anna)"),
        (("Ben feat. Anna", "Lied"), "Ben;Anna", "Lied"),
        (("Ben & Anna", "Lied"), "Ben;Anna", "Lied (with Anna)"),
        (("Ben", "Lied"), "Ben", "Lied - 2011 Remaster"),
        (("Ben", "Lied (Remastered 2009)"), "Ben", "Lied"),
        (("Ben", "Lied"), "Ben", "Lied - Mono / 2015 Remaster"),
        (("Ben", "Lied"), "Ben", "Lied - Radio Edit"),
        (("Björk", "Jóga"), "Bjork", "Joga"),
        (("The Vögel", "Don’t"), "Vögel", "Don't"),
        (
            ("Wind & Feuer", "Lied (Live)"),
            "Wind and Feuer",
            "Lied - Live",
        ),
        (("Zeichen", "!!!"), "Zeichen", "!!!"),
        (("Erde, Wind & Feuer", "Lied"), "Erde, Wind & Feuer", "Lied"),
        (("김", "노래"), "김", "노래"),
    ] {
        let l = [track(0, have.0, have.1, "Album", 200)];
        assert_eq!(
            find(&l, &want(artist, title, "", 201)),
            SURE,
            "{have:?} {artist} {title}"
        );
    }
}

#[test]
fn another_song_is_never_taken() {
    for (have, artist, title, secs) in [
        (("Ben", "Lied"), "Ben", "Lied (Live)", 200),
        (("Ben", "Lied (Live)"), "Ben", "Lied", 200),
        (("Ben", "Lied"), "Ben", "Lied - Instrumental", 200),
        (("Ben", "Lied (Instrumental)"), "Ben", "Lied", 200),
        (("Ben", "Lied (DJ X Remix)"), "Ben", "Lied", 200),
        (("Ben", "Lied"), "Ben", "Lied - DJ X Remix", 200),
        (("Ben", "Lied (Karaoke Version)"), "Ben", "Lied", 200),
        (("Cem", "Lied"), "Ben", "Lied", 200),
        (("Ben", "Lied"), "Ben", "Lied", 300),
        (("Ben", "Lied"), "", "Lied", 0),
        (("", "Lied"), "Ben", "Lied", 0),
        (("Ben", "Lied Zwei"), "Ben", "Lied", 200),
    ] {
        let l = [track(0, have.0, have.1, "Album", 200)];
        assert_eq!(
            find(&l, &want(artist, title, "", secs)),
            Found::No,
            "{have:?} {artist} {title}"
        );
    }
}

#[test]
fn what_is_not_certain_is_asked() {
    for (have, album, artist, title, secs) in [
        (("Ben", "Lied"), "Album", "Ben", "Lied", 215),
        (("Ben", "Lied"), "Album", "Ben", "Lied - From \"Film\"", 200),
        (("Ben", "Lied"), "Live in Bonn", "Ben", "Lied", 200),
        (("Ben", "Lied"), "Live in Bonn", "Ben", "Lied - Live", 200),
        (("Wind", "Lied"), "Album", "Erde, Wind & Feuer", "Lied", 200),
        (("Ben", "Lied"), "Album", "", "Lied", 200),
    ] {
        let l = [track(0, have.0, have.1, album, 200)];
        let f = find(&l, &want(artist, title, "", secs));
        assert!(
            matches!(&f, Found::Unsure(o, named) if o == &[0] && *named != artist.is_empty()),
            "{have:?} {title}: {f:?}"
        );
    }
}

#[test]
fn the_isrc_goes_first_and_the_album_breaks_a_tie() {
    let mut l = vec![
        track(0, "Ben", "Lied", "Album", 200),
        track(1, "Ben", "Anders geschrieben", "X", 500),
        track(2, "Ben", "Lied", "Single", 200),
    ];
    l[1].isrc = Some("DEA123456789".into());
    let mut w = want("Ben", "Lied", "Single", 200);
    assert_eq!(find(&l, &w), Found::Sure(2));
    w.isrc = Some("DEA123456789".into());
    assert_eq!(find(&l, &w), Found::Sure(1));
    // Who may not see it gets the next best.
    let s = Shelf::new(l.clone());
    assert_eq!(s.find(&w, None, &|i| i != id(1)), Found::Sure(2));
    l[0].recording = Some("AAAAAAAA-0000-4000-8000-000000000001".into());
    let s = Shelf::new(l);
    w.isrc = None;
    assert_eq!(
        s.find(&w, Some("aaaaaaaa-0000-4000-8000-000000000001"), &|_| true),
        Found::Sure(0)
    );
}

#[test]
fn two_artists_of_one_name_are_not_mixed() {
    let mut l = vec![
        track(0, "LISA", "Lied", "Eins", 200),
        track(1, "LiSA", "Lied", "Zwei", 201),
    ];
    (l[0].artist_item, l[1].artist_item) = (Some(id(77)), Some(id(78)));
    assert_eq!(find(&l, &want("LiSA", "Lied", "", 200)), Found::Sure(1));
    assert_eq!(find(&l, &want("LISA", "Lied", "", 201)), Found::Sure(0));
    assert_eq!(find(&l, &want("LiSA", "Lied", "Eins", 200)), Found::Sure(0));
    assert!(
        matches!(find(&l, &want("Lisa", "Lied", "", 200)), Found::Unsure(o, true) if o.len() == 2)
    );
}

/// What a song of the invented list is in the invented library.
enum Truth {
    Track(usize),
    Nothing,
    /// A person could say either.
    Open,
}

/// 40 artists with 8 songs each, half of them on a second release as well, and a list of 320 songs as another service writes it.
fn invented() -> (Vec<LibrarySong>, Vec<(WantedSong, Truth)>) {
    let first = [
        "Silber",
        "Die Nacht",
        "Café",
        "Nord",
        "Blau",
        "Jónas",
        "Kleine",
        "The Stone",
    ];
    let second = ["Wölfe", "Laterne", "& Söhne", "Berg", "Garden"];
    let titles = [
        "Morgen",
        "Weiter weg",
        "Don't Go",
        "Él mar",
        "Live Your Day",
        "Zug nach Süden",
        "Remix der Nacht",
        "7 Fragen",
    ];
    let (mut lib, mut list) = (Vec::new(), Vec::new());
    for a in 0..40 {
        let artist = format!("{} {}", first[a % 8], second[a / 8]);
        for (t, title) in titles.iter().enumerate() {
            let n = a * 8 + t;
            let secs = 150 + ((n * 37) % 170) as u64;
            let album = format!("Album {a}");
            let here = lib.len();
            let (w, truth) = match n % 16 {
                0 => (want(&artist, title, &album, secs), Truth::Track(here)),
                1 => (
                    want(
                        &format!("{artist};Gast"),
                        &format!("{title} (feat. Gast)"),
                        "",
                        secs + 1,
                    ),
                    Truth::Track(here),
                ),
                2 => (
                    want(&artist, &format!("{title} - Remastered 2014"), &album, secs),
                    Truth::Track(here),
                ),
                3 => (
                    want(&artist.to_uppercase(), &title.to_lowercase(), "", secs),
                    Truth::Track(here),
                ),
                4 => (
                    want(&artist, title, "Best Of", secs + 2),
                    Truth::Track(here),
                ),
                5 => (want(&artist, title, "", 0), Truth::Track(here)),
                6 => (
                    want(&artist, &format!("{title} - Live"), "Live", secs + 3),
                    Truth::Nothing,
                ),
                7 => (
                    want(&artist, &format!("{title} (Instrumental)"), &album, secs),
                    Truth::Nothing,
                ),
                8 => (want("Ganz Andere", title, "", secs), Truth::Nothing),
                9 => (
                    want(&artist, &format!("{title} - Club Remix"), "", secs + 4),
                    Truth::Nothing,
                ),
                10 => (want(&artist, "Gibt es nicht", "", secs), Truth::Nothing),
                11 => (want(&artist, title, "", secs + 14), Truth::Open),
                12 => (
                    want(
                        &artist,
                        &title.replace('\'', "’"),
                        &format!("{album} (Deluxe Edition)"),
                        secs,
                    ),
                    Truth::Track(here),
                ),
                13 => (want(&artist, title, "", secs + 90), Truth::Nothing),
                14 => (
                    want(&artist, &format!("{title} (From the Film)"), "", secs),
                    Truth::Open,
                ),
                _ => (
                    want(&artist, &format!("{title} - Single Version"), "", secs - 2),
                    Truth::Track(here),
                ),
            };
            lib.push(track(here, &artist, title, &album, secs));
            // The live and the instrumental one stand beside it on other albums: they must not be taken for it.
            if n.is_multiple_of(3) {
                let at = lib.len();
                lib.push(track(
                    at,
                    &artist,
                    &format!("{title} (Live)"),
                    "Live in Köln",
                    secs + 1,
                ));
            }
            if n % 5 == 1 {
                let at = lib.len();
                lib.push(track(
                    at,
                    &artist,
                    &format!("{title} [Instrumental]"),
                    &album,
                    secs,
                ));
            }
            let truth = match (truth, n % 16) {
                // The live one that stands there is the one that was meant.
                (Truth::Nothing, 6) if n.is_multiple_of(3) => Truth::Track(here + 1),
                (Truth::Nothing, 7) if n % 5 == 1 => Truth::Track(lib.len() - 1),
                (t, _) => t,
            };
            list.push((w, truth));
        }
    }
    (lib, list)
}

#[test]
fn an_invented_list_of_320_songs() {
    let (lib, list) = invented();
    let shelf = Shelf::new(lib);
    let (mut right, mut wrong, mut missed, mut asked) = (0, 0, 0, 0);
    let mut notes: Vec<String> = Vec::new();
    for (w, truth) in &list {
        match (shelf.find(w, None, &|_| true), truth) {
            (Found::Sure(i), Truth::Track(t)) if i == *t => right += 1,
            (Found::Sure(i), _) => {
                wrong += 1;
                let got = &shelf.song(i).title;
                notes.push(format!("wrong: {} - {} -> {got}", w.artist, w.title));
            }
            (Found::Unsure(..), Truth::Open) => asked += 1,
            (Found::No, Truth::Nothing) => {}
            (f, Truth::Track(_)) => {
                missed += 1;
                notes.push(format!("missed: {} - {} {f:?}", w.artist, w.title));
            }
            (f, _) => {
                asked += 1;
                notes.push(format!("asked: {} - {} {f:?}", w.artist, w.title));
            }
        }
    }
    let there = list
        .iter()
        .filter(|l| matches!(l.1, Truth::Track(_)))
        .count();
    assert_eq!((right, wrong, missed), (there, 0, 0), "{notes:#?}");
    // Only what a person could say either way is asked: two kinds of sixteen.
    assert_eq!(asked, list.len() / 8, "{notes:#?}");
}

/// 5,000 songs against 50,000 tracks. The bound is for a slow test machine without optimization.
#[test]
fn five_thousand_songs_against_fifty_thousand_tracks() {
    let lib: Vec<LibrarySong> = (0..50_000)
        .map(|n| {
            track(
                n,
                &format!("Artist {}", n / 10),
                &format!("Song {} (Remastered)", n % 500),
                &format!("Album {}", n / 10),
                200,
            )
        })
        .collect();
    let list: Vec<WantedSong> = (0..5_000)
        .map(|n| {
            want(
                &format!("Artist {n}"),
                &format!("Song {} - Live", (n * 10) % 500)
                    .replace(if n % 4 == 0 { "none" } else { " - Live" }, ""),
                "",
                200,
            )
        })
        .collect();
    let t = std::time::Instant::now();
    let shelf = Shelf::new(lib);
    let found = list
        .iter()
        .filter(|w| matches!(shelf.find(w, None, &|_| true), Found::Sure(_)))
        .count();
    assert_eq!(found, 3_750);
    let all = t.elapsed();
    assert!(all < std::time::Duration::from_secs(60), "{all:?}");
}
