#![allow(clippy::unwrap_used, clippy::expect_used)]
//! How the HTTP reader asks for its lists: what it brings home stays the same whatever the server's
//! pages look like, and a large library costs a bounded number of requests.
use crate::common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use common::fake_server::{Data, Fake, Load, Mode, Running, start};
use engine_import::{
    Flavor, HttpReader, Kept, LibrarySetup, Progress, Request, Source, SourceReader, SrcDb,
    SrcKind, Step, libraries_request_with, run_request_with, suggest_request,
};
use serde_json::{Value, json};

const TOKEN: &str = "s3cret-admin-key";
const FILMS: &str = "a0000000000000000000000000000001";
const SHOWS: &str = "a0000000000000000000000000000002";
const MUSIC: &str = "a0000000000000000000000000000003";

fn person(n: usize) -> String {
    format!("b{n:031x}")
}

fn id(kind: usize, n: usize) -> String {
    format!("c{kind:07x}{n:024x}")
}

/// Somebody's state of row `n`, every kind of it: watched, only started once, resumable, favourite,
/// rated, and nothing at all.
fn state(n: usize) -> Value {
    let mut all = serde_json::Map::new();
    for p in 1..=5 {
        let (played, count, ticks, favourite) = match (n + p) % 7 {
            0 => (true, 2, 0, false),
            1 => (false, 1, 0, false),
            2 => (false, 1, 6_000_000_000i64, false),
            3 => (false, 0, 0, true),
            _ => (false, 0, 0, false),
        };
        let mut ud = json!({"Played": played, "PlayCount": count, "PlaybackPositionTicks": ticks, "IsFavorite": favourite, "Key": "k"});
        if count > 0 {
            ud["LastPlayedDate"] = json!(format!("2025-03-{:02}T20:15:00.0000000Z", 1 + n % 28));
        }
        // One person rates, with thumbs up and down.
        if p == 4 && (n + p) % 7 == 4 {
            let likes = n.is_multiple_of(2);
            ud["Rating"] = json!(if likes { 7.5 } else { 1.0 });
            ud["Likes"] = json!(likes);
        }
        // Most titles somebody did nothing with have no row at all, some were cleared.
        let blank = (n + p) % 7 > 3 && ud.get("Rating").is_none();
        if !blank || (n + p).is_multiple_of(5) {
            all.insert(person(p), ud);
        }
    }
    Value::Object(all)
}

/// Films with versions, ratings and tags, series, music, other kinds and tagged folders; five people,
/// two of them with limits.
fn rich(films: usize) -> Data {
    let mut d = Data::default();
    for (n, name, policy) in [
        (1, "Boss", json!({"IsAdministrator": true})),
        (
            2,
            "Kid",
            json!({"MaxParentalRating": 12, "BlockedTags": ["Horror"]}),
        ),
        (
            3,
            "Guest",
            json!({"EnableAllFolders": false, "EnabledFolders": [FILMS]}),
        ),
        (4, "Anna", json!({"EnableContentDeletion": true})),
        (5, "Ben", json!({})),
    ] {
        d.users
            .push(json!({"Id": person(n), "Name": name, "Policy": policy}));
    }
    for (id, name, kind) in [
        (FILMS, "Films", "movies"),
        (SHOWS, "Shows", "tvshows"),
        (MUSIC, "Music", "music"),
    ] {
        d.folders
            .push(json!({"Id": id, "Name": name, "CollectionType": kind, "Tags": ["Lib"]}));
    }
    let options = json!({"Enabled": true, "PreferredMetadataLanguage": "de"});
    d.virtual_folders = Some(json!([
        {"ItemId": FILMS, "Name": "Films", "CollectionType": "movies", "Locations": ["/media/films"], "LibraryOptions": options},
        {"ItemId": SHOWS, "Name": "Shows", "CollectionType": "tvshows", "Locations": ["/media/shows"], "LibraryOptions": options},
        {"ItemId": MUSIC, "Name": "Music", "CollectionType": "music", "Locations": ["/media/music"], "LibraryOptions": options},
    ]));
    let streams = json!([{"Codec": "hevc", "Type": "Video"}, {"Codec": "aac", "Type": "Audio", "Path": "/not/this"}]);
    for n in 0..films {
        let path = format!("/media/films/Film {n}/Film {n}.mkv");
        let mut sources = vec![json!({"Id": "x", "Path": path, "MediaStreams": streams})];
        if n % 5 == 0 {
            sources.push(json!({"Id": "y", "Path": format!("/media/films/Film {n}/Film {n} - 4K.mkv"), "MediaStreams": streams}));
        }
        let mut v = json!({"Id": id(1, n), "Type": "Movie", "Name": format!("Film {n}"), "ProductionYear": 1980 + n % 40,
            "Path": path, "DateCreated": "2024-05-01T10:00:00.0000000Z", "ParentId": id(9, n % 3),
            "ProviderIds": {"Tmdb": (n + 1).to_string(), "Imdb": format!("tt{n:07}"), "Unknown": "u"},
            "OfficialRating": (["FSK-6", "FSK-12", "FSK-18", ""][n % 4]), "MediaSources": sources, "_lib": FILMS, "_ud": state(n),
            "ImageTags": {"Primary": "abc"}, "BackdropImageTags": ["def"]});
        if n % 6 == 1 {
            v["Tags"] = json!(["Horror", "Night"]);
            v["TagItems"] = json!([{"Name": "Item tag", "Id": 7}]);
        }
        if n % 9 == 2 {
            v["CustomRating"] = json!("FSK-16");
        }
        d.items.push(v);
    }
    for s in 0..3 {
        let path = format!("/media/shows/Show {s}");
        d.items.push(json!({"Id": id(2, s), "Type": "Series", "Name": format!("Show {s}"), "ProductionYear": 2001, "Path": path,
            "OfficialRating": "TV-14", "ProviderIds": {"Tvdb": format!("7{s}")}, "_lib": SHOWS, "_ud": state(s)}));
        d.items.push(json!({"Id": id(3, s), "Type": "Season", "Name": "Season 1", "IndexNumber": 1, "SeriesId": id(2, s),
            "ParentId": id(2, s), "_lib": SHOWS, "_ud": state(s + 1)}));
        for e in 0..6 {
            d.items.push(json!({"Id": id(4, s * 10 + e), "Type": "Episode", "Name": format!("Part {e}"), "IndexNumber": e + 1,
                "ParentIndexNumber": 1, "SeriesId": id(2, s), "ParentId": id(3, s), "Path": format!("{path}/S01E{e}.mkv"),
                "ProviderIds": {}, "_lib": SHOWS, "_ud": state(s * 10 + e)}));
        }
    }
    for n in 0..9 {
        d.items.push(json!({"Id": id(5, n), "Type": "Video", "Name": format!("Clip {n}"), "Path": format!("/media/films/clips/{n}.mp4"),
            "ParentId": id(9, 0), "Tags": ["Clip"], "_lib": FILMS, "_ud": state(n)}));
        d.items.push(json!({"Id": id(6, n), "Type": "Audio", "Name": format!("Track {n}"), "Path": format!("/media/music/a/{n}.flac"),
            "Album": "First", "AlbumArtist": "Band", "_lib": MUSIC, "_ud": state(n)}));
        d.items.push(json!({"Id": id(7, n), "Type": "MusicAlbum", "Name": format!("Album {n}"), "Path": format!("/media/music/a{n}"),
            "AlbumArtists": [{"Name": "Band", "Id": "z"}], "Tags": ["Loud"], "_lib": MUSIC, "_ud": state(n)}));
        d.items.push(json!({"Id": id(8, n), "Type": "MusicArtist", "Name": format!("Band {n}"), "_lib": MUSIC, "_ud": state(n)}));
    }
    for n in 0..3 {
        d.items.push(json!({"Id": id(9, n), "Type": "Folder", "Name": format!("Folder {n}"), "Path": format!("/media/films/{n}"),
            "Tags": [format!("folder {n}")], "_lib": FILMS, "_ud": {}}));
    }
    for n in 0..6 {
        let members = (0..n * 4).map(|m| id(1, (m * 3 + n) % films)).collect();
        d.boxsets.push((
            json!({"Id": id(10, n), "Name": format!("Set {n}"), "Type": "BoxSet", "Tags": ["Horror"], "OfficialRating": "FSK-12"}),
            members,
        ));
        let kind = if n % 2 == 0 { 1 } else { 6 };
        d.playlists.push((
            json!({"Id": id(11, n), "Name": format!("List {n}"), "Type": "Playlist", "_owner": person(1 + n % 5)}),
            (0..5).map(|m| id(kind, (m * 2 + n) % 9)).collect(),
        ));
    }
    d
}

fn server(d: Data, cap: usize) -> Running {
    start(Fake {
        data: d,
        mode: Mode::Normal,
        product: "Jellyfin Server",
        token: TOKEN,
        cap,
        hits: Default::default(),
    })
}

fn read(s: &Running, flavor: Flavor) -> SrcDb {
    HttpReader::new(flavor, &s.url, TOKEN).read().unwrap()
}

/// Everything in a snapshot as text, maps and sets in a fixed order; lists keep theirs. What nobody
/// uses is left out: the plays of a series or season, which only sum up their episodes.
fn dump(mut db: SrcDb, url: &str) -> String {
    let mut o = String::new();
    let sums: BTreeSet<_> = db
        .items
        .iter()
        .filter(|i| matches!(i.kind, SrcKind::Series | SrcKind::Season))
        .map(|i| i.id)
        .collect();
    db.data
        .retain(|d| !sums.contains(&d.item) || d.favourite || d.rating.is_some());
    for u in &mut db.users {
        let perms: BTreeMap<i64, bool> = std::mem::take(&mut u.perms).into_iter().collect();
        writeln!(o, "user {u:?} {perms:?}").unwrap();
    }
    for (name, rows) in [
        ("item", lines(&db.items)),
        ("file", lines(&db.files)),
        ("data", lines(&db.data)),
        ("collection", lines(&db.collections)),
        ("playlist", lines(&db.playlists)),
        ("track", lines(&db.tracks)),
        ("music", lines(&db.music)),
        ("music_data", lines(&db.music_data)),
        ("folder_tags", lines(&db.folder_tags)),
        ("library", lines(&db.libraries)),
        ("note", lines(&db.notes)),
    ] {
        for r in rows {
            writeln!(o, "{name} {r}").unwrap();
        }
    }
    let marks: BTreeMap<_, _> = db.marks.iter().collect();
    for (id, m) in marks {
        writeln!(o, "mark {id:?} {m:?}").unwrap();
    }
    let seen: BTreeMap<_, BTreeSet<_>> = db
        .seen_by
        .iter()
        .map(|(u, s)| (u, s.iter().collect()))
        .collect();
    for (u, s) in seen {
        writeln!(o, "seen {u:?} {s:?}").unwrap();
    }
    let folders: BTreeMap<_, _> = db.folders.iter().collect();
    let unlisted: BTreeSet<_> = db.unlisted.iter().collect();
    writeln!(
        o,
        "rest {folders:?} {unlisted:?} {} {} {} {:?} {:?} {:?} {:?}",
        db.complete,
        db.short_lists,
        db.skipped_data_rows,
        db.language,
        db.country,
        db.library_note,
        db.server_id
    )
    .unwrap();
    o.replace(url, "http://server")
}

fn lines<T: std::fmt::Debug>(rows: &[T]) -> Vec<String> {
    rows.iter().map(|r| format!("{r:?}")).collect()
}

/// The file was written by the reader that asked for one page after the other.
fn check(actual: &str, name: &str, how: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    if actual != want {
        let first = actual.lines().zip(want.lines()).find(|(a, b)| a != b);
        panic!("{how} differs from {name}: {first:#?}\n<<<{name}\n{actual}>>>");
    }
}

fn whatever_the_pages_look_like(flavor: Flavor, name: &str) {
    for (how, cap, camel, unsorted, version) in [
        ("one page", 1000, false, false, None),
        ("small pages", 7, false, false, None),
        ("small letters", 1000, true, false, None),
        ("no order", 1000, false, true, None),
        ("10.11", 1000, false, false, Some("10.11.5")),
        ("10.11, small pages", 7, false, false, Some("10.11.5")),
    ] {
        let mut d = rich(41);
        d.version = version;
        d.rows_only = version.is_some();
        d.camel = camel;
        d.emby = flavor == Flavor::Emby;
        d.unsorted = unsorted;
        let s = server(d, cap);
        check(&dump(read(&s, flavor), &s.url), name, how);
    }
}

#[test]
fn jellyfin_reads_the_same_whatever_the_pages_look_like() {
    whatever_the_pages_look_like(Flavor::Jellyfin, "http-jellyfin.txt");
}

#[test]
fn emby_reads_the_same_whatever_the_pages_look_like() {
    whatever_the_pages_look_like(Flavor::Emby, "http-emby.txt");
}

#[test]
fn a_server_that_answers_one_request_at_a_time_loses_nothing() {
    let want = {
        let s = server(rich(1700), 1000);
        dump(read(&s, Flavor::Jellyfin), &s.url)
    };
    for status in [429, 503, 500] {
        let mut d = rich(1700);
        d.load = Load {
            delay_ms: 2,
            alone_or: Some(status),
            ..Load::default()
        };
        let s = server(d, 1000);
        let got = dump(read(&s, Flavor::Jellyfin), &s.url);
        assert!(got == want, "status {status}");
        // It notices once and goes on one at a time.
        let refused = s.fake.data.load.refused.load(SeqCst);
        assert!(refused <= 4, "status {status}: {refused} refused");
    }
}

#[test]
fn a_page_that_fails_in_the_middle_is_asked_again_smaller() {
    let films = |most| {
        let mut d = rich(1700);
        d.users.truncate(1);
        d.most = most;
        d
    };
    let want = server(films(None), 1000);
    let s = server(films(Some(130)), 1000);
    let got = dump(read(&s, Flavor::Jellyfin), &s.url);
    assert!(got == dump(read(&want, Flavor::Jellyfin), &want.url));
}

#[test]
fn a_list_the_server_ends_early_is_read_to_its_end_and_named() {
    let mut d = rich(1700);
    d.withheld.insert(FILMS.into(), 1200);
    let s = server(d, 1000);
    let db = read(&s, Flavor::Jellyfin);
    let films = db.items.iter().filter(|i| i.name.starts_with("Film "));
    assert_eq!(films.count(), 1700);
    // The titles, the other files and the folders of the library.
    assert_eq!((db.short_lists, db.unlisted.len()), (3, 1));
}

#[test]
fn a_list_that_changes_while_it_is_read_is_read_to_its_end() {
    for (changes, last) in [(1, true), (-1, true)] {
        let mut d = rich(1701);
        d.load.changes = changes;
        let s = server(d, 1000);
        let db = read(&s, Flavor::Jellyfin);
        let has = |n: usize| db.items.iter().any(|i| i.name == format!("Film {n}"));
        assert!(has(0) && has(499));
        assert_eq!(has(1700), last, "{changes}");
        assert_eq!(db.short_lists, 0);
    }
}

/// A server that names the rows of the page as the total must not end the list after the first page.
#[test]
fn a_total_that_only_counts_the_page_does_not_end_the_list() {
    let mut d = rich(1000);
    d.users.truncate(2);
    d.page_total = true;
    let s = server(d, 1000);
    let db = read(&s, Flavor::Jellyfin);
    let films = db.items.iter().filter(|i| i.name.starts_with("Film "));
    assert_eq!((films.count(), db.short_lists), (1000, 0));
}

fn request(url: &str, dry_run: bool) -> Request {
    Request {
        source: Source::Jellyfin,
        mode: engine_import::Mode::Api,
        location: url.into(),
        token: Some(TOKEN.into()),
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run,
        images_dir: None,
        favourites_from_ratings: false,
    }
}

struct NoFolders;

impl engine_import::MediaFolders for NoFolders {
    fn resolve(&self, _: &std::path::Path) -> Option<std::path::PathBuf> {
        None
    }

    fn roots(&self) -> Vec<std::path::PathBuf> {
        vec![]
    }
}

/// What is read for the libraries alone gives the same answer as everything.
#[test]
fn the_libraries_come_out_the_same_from_the_short_reading() {
    let s = server(rich(60), 1000);
    let setup = LibrarySetup {
        folders: &NoFolders,
        path_maps: vec![],
        dry_run: true,
        books: false,
        language: None,
        language_fixed: false,
        named: false,
        leave_out: vec![],
        first_run: true,
    };
    let store = common::world().store;
    let full = engine_import::take_over(&store, &read(&s, Flavor::Jellyfin), &setup).unwrap();
    let short = engine_import::libraries_request(&store, &request(&s.url, true), &setup).unwrap();
    let text = |r| serde_json::to_string(&r).unwrap();
    assert_eq!(text(full.0), text(short.0));
}

/// Anna's only trace is a thumb down (or a title she only started, or a row that was cleared), on a
/// film or on a series, on servers of every kind.
#[test]
fn a_single_thumb_down_is_not_lost() {
    for (version, rows_only) in [("10.10.7", false), ("10.11.5", true), ("12.4", false)] {
        for (kind, n) in [(1, 1650), (2, 2), (4, 13)] {
            let mut d = rich(1700);
            d.users
                .retain(|u| u["Name"] == "Boss" || u["Name"] == "Anna");
            (d.version, d.rows_only) = (Some(version), rows_only);
            for (at, i) in d.items.iter_mut().enumerate() {
                let mut ud = json!({"Played": false, "PlayCount": 0, "PlaybackPositionTicks": 0, "IsFavorite": false});
                let mut rows = json!({});
                if i["Id"] == id(kind, n) {
                    ud["Rating"] = json!(0.0);
                    rows[person(4)] = ud;
                } else if at.is_multiple_of(9) {
                    rows[person(4)] = ud;
                }
                i["_ud"] = rows;
            }
            let s = server(d, 1000);
            let progress = Progress::default();
            let db = HttpReader::new(Flavor::Jellyfin, &s.url, TOKEN)
                .with_progress(progress.clone())
                .read()
                .unwrap();
            let found: Vec<_> = db
                .data
                .iter()
                .map(|d| (d.item.to_string(), d.rating))
                .collect();
            assert_eq!(found, [(id(kind, n), Some(0.0))], "{version}");
            // Jellyfin 10.11 can be asked for it, on the others the thumb down says: read it all.
            assert_eq!(progress.read_in_full(), u32::from(!rows_only), "{version}");
        }
    }
}

/// Jellyfin 10.11 can have several rows of a person for one title and filters by one of them, but
/// shows another: the filters call this film untouched, the list shows it as watched.
#[test]
fn a_title_with_two_rows_is_read_as_the_server_shows_it() {
    let mut d = rich(41);
    d.users.truncate(1);
    (d.version, d.rows_only) = (Some("10.11.5"), true);
    for i in &mut d.items {
        i["_ud"] = json!({});
    }
    d.items[3]["_ud"] = json!({person(1): {"Played": true, "PlayCount": 1, "PlaybackPositionTicks": 0, "IsFavorite": false, "_first": {}}});
    let s = server(d, 1000);
    let db = read(&s, Flavor::Jellyfin);
    assert_eq!(db.data.len(), 1);
    assert!(db.data[0].played && db.data[0].item.to_string() == id(1, 3));
}

/// The report says of a series that is not here whether there is a history. It follows from the
/// episodes, the server is not asked about each series.
#[test]
fn a_series_that_was_watched_whole_has_a_history() {
    let mut d = rich(3);
    d.users.truncate(1);
    for i in &mut d.items {
        // All of show 0, all but one episode of show 1, nothing of show 2.
        let played = i["Type"] == "Episode"
            && i["Path"].as_str().is_some_and(|p| {
                p.contains("Show 0/") || p.contains("Show 1/") && !p.contains("E3")
            });
        i["_ud"] = if played {
            json!({person(1): {"Played": true, "PlayCount": 1, "PlaybackPositionTicks": 0, "IsFavorite": false}})
        } else {
            json!({})
        };
    }
    let s = server(d, 1000);
    let r = run_request_with(
        &common::world().store,
        &request(&s.url, true),
        None,
        &Progress::default(),
    )
    .unwrap();
    let of = |name: &str, kind: &str| {
        let all = r
            .unmatched
            .iter()
            .filter(|u| u.kind == kind && u.name == name);
        all.map(|u| u.has_watch_data).collect::<Vec<_>>()
    };
    assert_eq!(of("Show 0", "series"), [true]);
    assert_eq!(
        (of("Show 1", "series"), of("Show 2", "series")),
        (vec![false], vec![false])
    );
    let seasons = of("Season 1", "season");
    assert_eq!(seasons.iter().filter(|h| **h).count(), 1);
}

/// Titles are read once for all steps; people, their rights and their states every time.
#[test]
fn a_kept_reading_never_brings_old_people_or_states() {
    let mut d = rich(41);
    d.users
        .retain(|u| u["Name"] != "Kid" && u["Name"] != "Guest");
    let first = server(d, 1000);
    let kept = Kept::default();
    let reader = |url: &str| {
        HttpReader::new(Flavor::Jellyfin, url, TOKEN).with_progress(Progress::with_titles(&kept))
    };
    let lists = |s: &Running| {
        let hits = std::mem::take(&mut *s.fake.hits.lock().unwrap());
        let of = |parent: &str| {
            hits.iter()
                .filter(|h| h.starts_with("/Items") && h.contains(parent))
                .count()
        };
        (of("ParentId=a00"), of("ParentId=c00"))
    };
    let places = reader(&first.url).read_places().unwrap();
    assert!(lists(&first).0 > 0);
    let full = reader(&first.url).read().unwrap();
    assert_eq!(lists(&first), (0, 6), "only the collections are new");
    let again = reader(&first.url).read().unwrap();
    assert_eq!(
        lists(&first),
        (0, 0),
        "titles or collections were read again"
    );
    assert_eq!(
        dump(again, &first.url),
        dump(read(&first, Flavor::Jellyfin), &first.url)
    );
    assert_eq!(lines(&places.items), lines(&full.items));
    assert_eq!(
        dump(full, &first.url),
        dump(read(&first, Flavor::Jellyfin), &first.url)
    );
    // Somebody with a limit: everything their rights are made of is read now.
    let s = server(rich(41), 1000);
    reader(&s.url).read_places().unwrap();
    lists(&s);
    reader(&s.url).read().unwrap();
    let full = reader(&s.url).read().unwrap();
    // The titles once more for each of the two, the collections only for the first.
    let (titles, sets) = lists(&s);
    assert!(titles > 6 && sets == 6, "{titles} {sets}");
    assert_eq!(dump(full, &s.url), dump(read(&s, Flavor::Jellyfin), &s.url));
}

/// Everybody without a limit, so titles are kept.
fn no_limits() -> Data {
    let mut d = rich(41);
    d.users
        .retain(|u| u["Name"] != "Kid" && u["Name"] != "Guest");
    d
}

fn another_film(library: &str) -> Value {
    json!({"Id": id(1, 99), "Type": "Movie", "Name": "New", "Path": "/media/films/New/New.mkv", "ProviderIds": {"Tmdb": "99"},
        "_lib": library, "_ud": {}})
}

fn keeping(s: &Running, kept: &Kept) -> HttpReader {
    HttpReader::new(Flavor::Jellyfin, &s.url, TOKEN).with_progress(Progress::with_titles(kept))
}

/// How often the films and how many collections were read since the last time.
fn asked(s: &Running) -> (usize, usize) {
    let hits = std::mem::take(&mut *s.fake.hits.lock().unwrap());
    let films = |h: &&String| h.contains(&format!("ParentId={FILMS}")) && h.contains("ProviderIds");
    let sets = |h: &&String| h.starts_with("/Items") && h.contains("ParentId=c0");
    (
        hits.iter().filter(films).count(),
        hits.iter().filter(sets).count(),
    )
}

fn same_as_new(s: &Running, db: SrcDb, what: &str) {
    let new = dump(read(s, Flavor::Jellyfin), &s.url);
    assert!(dump(db, &s.url) == new, "{what}: not what is there now");
    asked(s);
}

/// The old server was still scanning: what came after the titles were kept has a state, or is in a
/// collection or a playlist, and is not dropped.
#[test]
fn a_title_that_came_after_the_kept_reading_is_not_lost() {
    let later = |of: &mut (Value, Vec<String>)| {
        let all: Vec<_> = of.1.iter().cloned().chain([id(1, 99)]).collect();
        of.0["_later"] = json!(all);
    };
    for what in ["watched", "favourite", "collection", "playlist"] {
        for version in [None, Some("10.11.5")] {
            let mut d = no_limits();
            (d.version, d.rows_only) = (version, version.is_some());
            let mut film = another_film(FILMS);
            film["_new"] = json!(true);
            match what {
                "watched" => film["_ud"][person(5)] = json!({"Played": true, "PlayCount": 1}),
                "favourite" => film["_ud"][person(5)] = json!({"IsFavorite": true}),
                "collection" => later(&mut d.boxsets[2]),
                _ => later(&mut d.playlists[0]),
            }
            d.items.push(film);
            let s = server(d, 1000);
            let kept = Kept::default();
            keeping(&s, &kept).read_places().unwrap();
            keeping(&s, &kept).read().unwrap();
            s.fake.data.news.store(true, SeqCst);
            asked(&s);
            let db = keeping(&s, &kept).read().unwrap();
            assert_eq!(asked(&s).0, 1, "{what}: the titles once more");
            assert!(db.items.iter().any(|i| i.name == "New"), "{what}");
            same_as_new(&s, db, what);
            let db = keeping(&s, &kept).read().unwrap();
            assert_eq!(asked(&s), (0, 0), "{what}: everything is known now");
            same_as_new(&s, db, what);
        }
    }
}

/// A film the libraries do not list, however often they are read.
#[test]
fn a_title_no_library_lists_does_not_read_them_every_time() {
    let mut d = no_limits();
    let mut film = another_film("a0000000000000000000000000000009");
    film["_ud"][person(5)] = json!({"Played": true, "PlayCount": 1});
    d.items.push(film);
    let s = server(d, 1000);
    let kept = Kept::default();
    keeping(&s, &kept).read_places().unwrap();
    asked(&s);
    keeping(&s, &kept).read().unwrap();
    assert!(asked(&s).0 <= 1, "more than once");
    for _ in 0..2 {
        let db = keeping(&s, &kept).read().unwrap();
        assert_eq!(asked(&s), (0, 0), "again");
        same_as_new(&s, db, "a film nobody lists");
    }
}

/// A person who may see everything names what is in a collection, whoever comes first. When everybody
/// has a limit, it is what all of them see together.
#[test]
fn a_collection_holds_what_everybody_together_may_see() {
    let films = |change: &dyn Fn(&mut Data)| {
        let mut d = rich(41);
        change(&mut d);
        let s = server(d, 1000);
        let mut all = read(&s, Flavor::Jellyfin).collections;
        all.sort_by_key(|c| c.id);
        let ids = |c: engine_import::SrcCollection| {
            let ids = c.members.iter().map(|m| m.to_string());
            ids.collect::<BTreeSet<_>>()
        };
        (all.into_iter().map(ids).collect::<Vec<_>>(), s)
    };
    let of = |d: &Data| {
        let sets = d.boxsets.iter().map(|(_, m)| m.iter().cloned().collect());
        sets.collect::<Vec<BTreeSet<String>>>()
    };
    let (there, s) = films(&|_| {});
    assert_eq!(there, of(&s.fake.data));
    // The administrator comes last, behind a limited one and one who is switched off.
    let (there, s) = films(&|d| {
        d.users[0]["Policy"]["MaxParentalRating"] = json!(6);
        d.users[3]["Policy"]["IsDisabled"] = json!(true);
        d.users[4]["Policy"]["IsAdministrator"] = json!(true);
    });
    assert_eq!(there, of(&s.fake.data));
    // Half of the films each; nobody sees the last one.
    let (there, s) = films(&|d| {
        d.users.truncate(2);
        d.users[0]["Policy"]["BlockedTags"] = json!(["one", "none"]);
        d.users[1]["Policy"] = json!({"BlockedTags": ["two", "none"]});
        let films = d.items.iter_mut().filter(|i| i["Type"] == "Movie");
        for (n, film) in films.enumerate() {
            let tag = ["one", "two"][n % 2];
            film["Tags"] = json!([tag]);
        }
        for set in &mut d.boxsets {
            set.0["Tags"] = json!([]);
        }
        let last = d.boxsets[5].1[0].clone();
        let last = d.items.iter_mut().find(|i| i["Id"] == *last).unwrap();
        last["Tags"] = json!(["none"]);
    });
    let mut all = of(&s.fake.data);
    let nobody = &s.fake.data.boxsets[5].1[0];
    for set in &mut all {
        set.remove(nobody);
    }
    assert_eq!(there, all);
}

/// Everybody is kept from all the films: whether the collections hold something nobody can say, so they
/// are named. An empty one of a server that shows somebody everything is just empty.
#[test]
fn a_collection_nobody_may_see_into_is_named() {
    let named = |limited: bool| {
        let mut d = rich(41);
        d.users.truncate(1);
        if limited {
            d.users[0]["Policy"]["BlockedTags"] = json!(["none"]);
            let films = d.items.iter_mut().filter(|i| i["Type"] == "Movie");
            films.for_each(|f| f["Tags"] = json!(["none"]));
        }
        d.boxsets.truncate(2);
        d.boxsets[0].1.clear();
        d.boxsets[1].1.truncate(usize::from(limited));
        let s = server(d, 1000);
        let store = common::world().store;
        let r = engine_import::run_request(&store, &request(&s.url, true), None).unwrap();
        let of = r.unmatched.into_iter().filter(|u| u.kind == "collection");
        of.map(|u| u.name).collect::<Vec<_>>()
    };
    assert_eq!(named(true), ["Set 0", "Set 1"]);
    assert!(named(false).is_empty());
}

/// Every list of the test server is shown to everybody.
#[test]
fn playlists_others_see_too_are_counted() {
    let shared = |people: usize| {
        let mut d = rich(41);
        d.users.truncate(people);
        d.playlists.truncate(1);
        for film in d.items.iter_mut().filter(|i| i["Type"] == "Movie") {
            film["ProviderIds"] = json!({"Tmdb": "949"});
        }
        let s = server(d, 1000);
        let store = common::world().store;
        let r = engine_import::run_request(&store, &request(&s.url, true), None).unwrap();
        let r = serde_json::to_value(&r).unwrap();
        assert_eq!(r["playlists"]["created"], 1);
        r["playlists"]["shared"].as_u64()
    };
    assert_eq!((shared(3), shared(1)), (Some(1), None));
}

/// An empty private list is counted, one that everybody sees is named.
#[test]
fn a_private_playlist_is_not_named() {
    let mut d = rich(41);
    d.playlists.truncate(2);
    d.playlists[1].0["_private"] = json!(person(5));
    let s = server(d, 1000);
    let store = common::world().store;
    let r = engine_import::run_request(&store, &request(&s.url, true), None).unwrap();
    let named = r.unmatched.iter().filter(|u| u.kind == "playlist");
    assert_eq!(
        named.map(|u| u.name.as_str()).collect::<Vec<_>>(),
        ["List 0"]
    );
    let r = serde_json::to_value(&r).unwrap();
    assert_eq!(r["playlists"]["private_empty"], 1);
}

/// While nobody's rights could be read nobody was asked what is in a collection. That is not kept.
#[test]
fn collections_nobody_was_asked_about_are_read_again() {
    let mut d = rich(41);
    d.users.truncate(1);
    d.users[0]["_policy_later"] = d.users[0]["Policy"].clone();
    d.users[0]["Policy"] = json!({"IsAdministrator": true, "_as_it_is": true});
    let s = server(d, 1000);
    let kept = Kept::default();
    let db = keeping(&s, &kept).read().unwrap();
    assert!(db.collections.iter().all(|c| c.members.is_empty()));
    s.fake.data.news.store(true, SeqCst);
    let db = keeping(&s, &kept).read().unwrap();
    same_as_new(&s, db, "collections");
}

#[test]
fn a_collection_keeps_the_order_it_is_shown_in() {
    let mut d = rich(41);
    let order = [7, 3, 30, 12].map(|n| id(1, n));
    d.boxsets[3].1 = order.to_vec();
    let s = server(d, 1000);
    let db = read(&s, Flavor::Jellyfin);
    let set = db.collections.iter().find(|c| c.name == "Set 3").unwrap();
    let got: Vec<_> = set.members.iter().map(|m| m.to_string()).collect();
    assert_eq!(got, order);
}

/// "Various Artists" plays on no track.
#[test]
fn a_favourite_artist_who_only_has_albums_is_read() {
    let mut d = rich(41);
    d.items.push(json!({"Id": id(8, 99), "Type": "MusicArtist", "Name": "Various", "_lib": MUSIC, "_album_only": true,
        "_ud": {(person(5)): {"IsFavorite": true}}}));
    let s = server(d, 1000);
    let db = read(&s, Flavor::Jellyfin);
    let artist = db.music.iter().find(|m| m.name == "Various").unwrap();
    let who: Vec<_> = db
        .music_data
        .iter()
        .filter(|d| d.item == artist.id)
        .collect();
    assert_eq!((who.len(), who[0].favourite), (1, true));
}

/// Known titles went into a collection and out of it: only that one is read again. A server that does
/// not say so is asked for all of them.
#[test]
fn a_collection_that_changed_is_read_again() {
    for no_etag in [false, true] {
        let mut d = no_limits();
        d.no_etag = no_etag;
        // As many as before.
        let other: Vec<_> = (0..d.boxsets[2].1.len()).map(|n| id(1, 30 + n)).collect();
        d.boxsets[2].0["_later"] = json!(other);
        let s = server(d, 1000);
        let kept = Kept::default();
        keeping(&s, &kept).read_places().unwrap();
        keeping(&s, &kept).read().unwrap();
        s.fake.data.news.store(true, SeqCst);
        asked(&s);
        let db = keeping(&s, &kept).read().unwrap();
        assert_eq!(asked(&s), (0, if no_etag { 6 } else { 1 }));
        same_as_new(&s, db, "a collection");
    }
}

/// Whoever searches again wants to see what is there now; taking over goes on with that.
#[test]
fn a_new_search_reads_everything_again() {
    let s = server(no_limits(), 1000);
    let store = common::world().store;
    let kept = Kept::default();
    let films = |dry_run: bool| {
        let setup = LibrarySetup {
            folders: &NoFolders,
            path_maps: vec![],
            dry_run,
            books: false,
            language: None,
            language_fixed: false,
            named: false,
            leave_out: vec![],
            first_run: true,
        };
        let progress = Progress::with_titles(&kept);
        libraries_request_with(&store, &request(&s.url, dry_run), &setup, &progress).unwrap();
        asked(&s).0
    };
    assert_eq!([films(true), films(false)], [1, 0]);
    keeping(&s, &kept).read().unwrap();
    assert_eq!(asked(&s), (0, 6));
    assert_eq!([films(true), films(false)], [1, 0], "searched again");
    keeping(&s, &kept).read().unwrap();
    assert_eq!(asked(&s), (0, 6), "collections of an earlier search");
}

#[test]
fn a_cancelled_reading_stops_and_writes_nothing() {
    let mut d = rich(1700);
    d.load.delay_ms = 40;
    let s = server(d, 1000);
    let store = common::world().store;
    let progress = Progress::default();
    std::thread::scope(|t| {
        let work = t.spawn(|| run_request_with(&store, &request(&s.url, false), None, &progress));
        while progress.at().is_none_or(|at| at.step != Step::Collections) {
            assert!(!work.is_finished());
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        progress.cancel();
        let e = work.join().unwrap().unwrap_err();
        assert!(e.to_string().contains("cancelled"), "{e}");
    });
    let asked = || s.fake.hits.lock().unwrap().len();
    let before = asked();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(asked(), before);
    let users = engine_domain::UserRepo::by_name(&store, "Anna").unwrap();
    assert!(users.is_none());
}

// ---- A large library ----

/// A server of any size; every row is made when it is asked for.
struct Large {
    films: usize,
    series: usize,
    seasons: usize,
    episodes: usize,
    songs: usize,
    sets: usize,
    people: usize,
    /// The last ones of the people have an age limit.
    limited: usize,
    /// The first ones give thumbs up and down.
    rating: usize,
    version: &'static str,
    /// "No favourite" only finds titles with a row (Jellyfin 10.11).
    rows_only: bool,
    load: Load,
    /// Each request and the round trip it belongs to.
    hits: std::sync::Mutex<Vec<(String, usize)>>,
}

#[derive(Clone, Copy)]
enum Row {
    Film(usize),
    Series(usize),
    Season(usize),
    Episode(usize),
    Song(usize),
}

/// What a person did with a title: plays, watched, resume point, favourite, rating.
struct Did(usize, bool, bool, bool, Option<f64>);

impl Large {
    fn new() -> Large {
        Large {
            films: 5000,
            series: 1000,
            seasons: 3000,
            episodes: 60_000,
            songs: 0,
            sets: 100,
            people: 5,
            limited: 1,
            rating: 0,
            version: "10.11.5",
            rows_only: true,
            load: Load {
                delay_ms: 20,
                ..Load::default()
            },
            hits: Default::default(),
        }
    }

    /// The library a tester's move did not get through.
    fn of_the_tester() -> Large {
        Large {
            films: 3060,
            series: 1025,
            seasons: 4100,
            episodes: 57_674,
            songs: 64_007,
            sets: 528,
            people: 25,
            limited: 2,
            rating: 3,
            ..Large::new()
        }
    }

    fn row(&self, n: usize) -> Row {
        let mut n = n;
        for (size, of) in [
            (self.films, Row::Film as fn(usize) -> Row),
            (self.series, Row::Series),
            (self.seasons, Row::Season),
            (self.episodes, Row::Episode),
        ] {
            if n < size {
                return of(n);
            }
            n -= size;
        }
        Row::Song(n)
    }

    fn titles(&self) -> usize {
        self.films + self.series + self.seasons + self.episodes
    }

    fn did(&self, person: usize, n: usize) -> Did {
        let x = n * 7 + person * 13;
        let plays = if x.is_multiple_of(40) { 1 + x % 3 } else { 0 };
        let rating = (person <= self.rating && x.is_multiple_of(501))
            .then_some(if n.is_multiple_of(2) { 10.0 } else { 1.0 });
        // Every seventh of them was only started.
        let watched = plays > 0 && !x.is_multiple_of(280);
        Did(
            plays,
            watched,
            x.is_multiple_of(560),
            x.is_multiple_of(900),
            rating,
        )
    }

    /// The person has a row for it, maybe one that says nothing any more.
    fn touched(&self, person: usize, n: usize) -> bool {
        let Did(plays, watched, resume, favourite, rating) = self.did(person, n);
        plays > 0
            || watched
            || resume
            || favourite
            || rating.is_some()
            || (n + person).is_multiple_of(97)
    }

    fn json(&self, n: usize, person: Option<usize>) -> Value {
        let (kind, k, at) = match self.row(n) {
            Row::Film(at) => ("Movie", 20, at),
            Row::Series(at) => ("Series", 21, at),
            Row::Season(at) => ("Season", 22, at),
            Row::Episode(at) => ("Episode", 23, at),
            Row::Song(at) => ("Audio", 24, at),
        };
        let mut v = json!({"Id": id(k, at), "Type": kind, "Name": format!("{kind} {at}"), "Path": format!("/media/{kind}/{at}.mkv")});
        if let Some(p) = person {
            let Did(plays, watched, resume, favourite, rating) = self.did(p, n);
            v["UserData"] = json!({"Played": watched, "PlayCount": plays, "PlaybackPositionTicks": if resume { 600_000_000 } else { 0 },
                "IsFavorite": favourite, "Rating": rating});
        }
        v
    }

    fn answer(&self, uri: &Uri) -> Response {
        let q: BTreeMap<&str, &str> = uri
            .query()
            .unwrap_or_default()
            .split('&')
            .filter_map(|p| p.split_once('='))
            .collect();
        let path = uri.path();
        let json = match path {
            "/System/Info" => json!({"Version": self.version, "Id": "large"}),
            "/Users" => (1..=self.people)
                .map(|n| {
                    let mut p = json!({"IsAdministrator": n == 1, "EnableAllFolders": true, "EnabledFolders": [],
                        "BlockUnratedItems": [], "BlockedTags": [], "AccessSchedules": []});
                    if n > self.people - self.limited {
                        p["MaxParentalRating"] = json!(12);
                    }
                    json!({"Id": person(n), "Name": format!("P{n}"), "Policy": p})
                })
                .collect(),
            "/Library/MediaFolders" => json!({"Items": [{"Id": FILMS, "Name": "Films"}, {"Id": SHOWS, "Name": "Shows"},
                {"Id": MUSIC, "Name": "Music"}], "TotalRecordCount": 3}),
            "/Library/VirtualFolders" => json!([
                {"ItemId": FILMS, "Name": "Films", "CollectionType": "movies", "Locations": ["/media/Movie"]},
                {"ItemId": SHOWS, "Name": "Shows", "CollectionType": "tvshows", "Locations": ["/media/Episode"]},
                {"ItemId": MUSIC, "Name": "Music", "CollectionType": "music", "Locations": ["/media/Audio"]},
            ]),
            _ if path.ends_with("/Items") || path.starts_with("/Artists") => self.list(path, &q),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        axum::Json(json).into_response()
    }

    fn list(&self, path: &str, q: &BTreeMap<&str, &str>) -> Value {
        let num = |k: &str| q.get(k).and_then(|v| v.parse::<usize>().ok());
        let (at, limit) = (num("StartIndex").unwrap_or(0), num("Limit").unwrap_or(20));
        let page = |total: usize, row: &dyn Fn(usize) -> Value| {
            let rows: Vec<Value> = (at..total.min(at + limit)).map(row).collect();
            json!({"Items": rows, "TotalRecordCount": total})
        };
        let kinds: Vec<&str> = q
            .get("IncludeItemTypes")
            .map_or(vec![], |t| t.split("%2C").collect());
        if kinds == ["BoxSet"] {
            return page(self.sets, &|n| {
                let mut set =
                    json!({"Id": id(10, n), "Type": "BoxSet", "Name": format!("Set {n}")});
                if q.get("Fields").is_some_and(|f| f.contains("Etag")) {
                    set["Etag"] = json!("the same");
                }
                set
            });
        }
        if q.get("ParentId").is_some_and(|p| p.starts_with("c000000a")) {
            // As the real ones: without a person a collection is empty.
            let titles = if q.contains_key("UserId") { 12 } else { 0 };
            return page(titles, &|n| self.json(n, None));
        }
        let who = path
            .strip_prefix("/Users/")
            .and_then(|p| p.split('/').next());
        let who = who.and_then(|t| (1..=self.people).find(|n| person(*n) == t));
        let has = |k: &str| kinds.contains(&k);
        let wanted = |n: &usize| {
            let (there, library) = match self.row(*n) {
                Row::Film(_) => (has("Movie"), FILMS),
                Row::Series(_) => (has("Series"), SHOWS),
                Row::Season(_) => (has("Season"), SHOWS),
                Row::Episode(_) => (has("Episode"), SHOWS),
                Row::Song(_) => (has("Audio"), MUSIC),
            };
            let fits = |f: &str| {
                let Did(_, watched, resume, favourite, rating) = self.did(who.unwrap(), *n);
                match f {
                    "IsPlayed" => watched,
                    "IsFavorite" => favourite,
                    "IsResumable" => resume,
                    "Likes" => rating.is_some_and(|r| r > 6.5),
                    f => panic!("{f}"),
                }
            };
            there
                && q.get("ParentId").is_none_or(|p| *p == library)
                && q.get("Filters").is_none_or(|f| fits(f))
                && q.get("IsFavorite").is_none_or(|f| {
                    let favourite = fits("IsFavorite");
                    if *f == "true" {
                        favourite
                    } else {
                        !favourite && (!self.rows_only || self.touched(who.unwrap(), *n))
                    }
                })
        };
        let mut rows: Vec<usize> = (0..self.titles() + self.songs).filter(wanted).collect();
        if q.get("SortBy") == Some(&"PlayCount") {
            let who = who.unwrap();
            let plays = |n: usize| self.touched(who, n).then(|| self.did(who, n).0);
            rows.sort_by_key(|n| std::cmp::Reverse(plays(*n)));
        }
        let state = who.filter(|_| q.get("EnableUserData") == Some(&"true"));
        page(rows.len(), &|n| self.json(rows[n], state))
    }

    /// Every state the import uses, as `person title plays watched resume favourite rating`.
    fn states(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for p in 1..=self.people {
            for n in 0..self.titles() {
                let Did(plays, watched, resume, favourite, rating) = self.did(p, n);
                let title = matches!(self.row(n), Row::Film(_) | Row::Episode(_));
                if favourite || rating.is_some() || title && (plays > 0 || resume) {
                    let at = self.json(n, None);
                    let at = at["Id"].as_str().unwrap();
                    let line = (person(p), at, plays, watched, resume, favourite, rating);
                    out.insert(format!("{line:?}"));
                }
            }
        }
        out
    }

    fn start(self) -> (String, Arc<Large>) {
        let l = Arc::new(self);
        let state = Arc::clone(&l);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let s = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(s.local_addr().unwrap().port()).unwrap();
                let app = Router::new().fallback(large_handle).with_state(state);
                axum::serve(s, app).await.unwrap();
            });
        });
        (format!("http://127.0.0.1:{}", rx.recv().unwrap()), l)
    }

    /// Requests, round trips and requests at once since the last time.
    fn seen(&self) -> (Vec<String>, usize, usize) {
        let hits = std::mem::take(&mut *self.hits.lock().unwrap());
        // The parts of a reading come one after the other: each has the trips up to its last request.
        let mut parts: Vec<(&str, usize, usize)> = Vec::new();
        for (hit, trip) in &hits {
            let has = |t: &str| hit.contains(t);
            let part = match () {
                () if has("ParentId=c") => "collections",
                () if has("Playlist") => "playlists",
                () if has("Artists") || has("=Audio&") || has("=MusicAlbum&") => "music",
                () if has("BoxSet%2C") => "what people with a limit see",
                () if has("ParentId=a") && has("Video") => "other files",
                () if has("ParentId=a") => "titles",
                () if hit.starts_with("/Users/") => "states",
                () => "server",
            };
            match parts.iter_mut().find(|p| p.0 == part) {
                Some(p) => (p.1, p.2) = (p.1 + 1, p.2.max(*trip)),
                None => parts.push((part, 1, *trip)),
            }
        }
        println!("part, requests, last trip: {parts:?}");
        let hits = hits.into_iter().map(|(h, _)| h).collect();
        let (trips, at_once) = (&self.load.trips, &self.load.at_once);
        (hits, trips.swap(0, SeqCst), at_once.swap(0, SeqCst))
    }
}

async fn large_handle(State(l): State<Arc<Large>>, uri: Uri) -> Response {
    let trip = l.load.trips.load(SeqCst) + 1;
    l.hits.lock().unwrap().push((uri.to_string(), trip));
    l.load.answer(|| l.answer(&uri)).await
}

fn states_of(db: &SrcDb) -> BTreeSet<String> {
    let sums: BTreeSet<_> = db
        .items
        .iter()
        .filter(|i| matches!(i.kind, SrcKind::Series | SrcKind::Season))
        .map(|i| i.id)
        .collect();
    db.data
        .iter()
        .filter(|d| !sums.contains(&d.item) || d.favourite || d.rating.is_some())
        .map(|d| {
            let (who, at, resume) = (d.user.to_string(), d.item.to_string(), d.position_ms > 0);
            let at = at.as_str();
            let plays = d.play_count as usize;
            format!(
                "{:?}",
                (who, at, plays, d.played, resume, d.favourite, d.rating)
            )
        })
        .collect()
}

/// Not the time is measured but how many requests there were and how many had to wait for another:
/// times the seconds a page takes, that is how long the reading lasts.
#[test]
fn a_large_library_is_read_in_few_round_trips() {
    let (url, l) = Large::new().start();
    let db = HttpReader::new(Flavor::Jellyfin, &url, TOKEN)
        .read()
        .unwrap();
    assert_eq!(db.items.len(), l.titles());
    assert_eq!((db.collections.len(), db.seen_by.len()), (100, 1));
    assert!(db.collections.iter().all(|c| c.members.len() == 12));
    assert!(states_of(&db) == l.states());
    let (hits, trips, at_once) = l.seen();
    let asked = hits.len();
    println!("{asked} requests, {trips} round trips, {at_once} at once");
    assert!(
        asked <= 400 && trips <= 160 && at_once <= 4,
        "{asked} requests, {trips} round trips, {at_once} at once"
    );
}

/// A tester's search went on for an hour: it read everything of all 25 people.
#[test]
fn looking_for_the_libraries_asks_nothing_about_single_people() {
    let (url, l) = Large::of_the_tester().start();
    suggest_request(&common::world().store, &request(&url, true)).unwrap();
    let (hits, trips, at_once) = l.seen();
    println!("{} requests, {trips} round trips", hits.len());
    assert!(hits.iter().all(|h| !h.starts_with("/Users/")));
    assert!(hits.len() <= 60 && trips <= 30 && at_once <= 4, "{trips}");
}

#[test]
fn the_move_of_25_people_reads_only_what_they_marked() {
    let (url, l) = Large::of_the_tester().start();
    let progress = Progress::default();
    let db = HttpReader::new(Flavor::Jellyfin, &url, TOKEN)
        .with_progress(progress.clone())
        .read()
        .unwrap();
    assert_eq!(progress.read_in_full(), 0);
    assert_eq!((db.items.len(), db.seen_by.len()), (l.titles(), 2));
    assert!(states_of(&db) == l.states());
    let (hits, trips, at_once) = l.seen();
    let asked = hits.len();
    println!("{asked} requests, {trips} round trips, {at_once} at once");
    assert!(
        asked <= 1500 && trips <= 480 && at_once <= 4,
        "{asked} requests, {trips} round trips, {at_once} at once"
    );
}

/// Other versions can not be asked for all rows: only people who rate titles are read in full.
#[test]
fn the_move_of_25_people_from_jellyfin_12_reads_few_of_them_in_full() {
    let large = Large {
        version: "12.4",
        rows_only: false,
        ..Large::of_the_tester()
    };
    let (url, l) = large.start();
    let progress = Progress::default();
    let db = HttpReader::new(Flavor::Jellyfin, &url, TOKEN)
        .with_progress(progress.clone())
        .read()
        .unwrap();
    assert_eq!(progress.read_in_full(), 3);
    assert!(states_of(&db) == l.states());
    let (hits, trips, at_once) = l.seen();
    let asked = hits.len();
    println!("{asked} requests, {trips} round trips, {at_once} at once");
    assert!(
        asked <= 1700 && trips <= 560 && at_once <= 4,
        "{asked} requests, {trips} round trips, {at_once} at once"
    );
}

/// Looking for the libraries, taking them over, the preview and the move, one after the other.
#[test]
fn all_four_steps_read_titles_and_collections_only_as_often_as_they_must() {
    let (url, l) = Large::of_the_tester().start();
    let kept = Kept::default();
    let mut all = Vec::new();
    for places in [true, true, false, false] {
        let progress = Progress::with_titles(&kept);
        let reader = HttpReader::new(Flavor::Jellyfin, &url, TOKEN).with_progress(progress);
        if places {
            reader.read_places().unwrap();
        } else {
            assert!(states_of(&reader.read().unwrap()) == l.states());
        }
        let (hits, trips, _) = l.seen();
        all.push((hits.len(), trips));
    }
    println!("four steps, requests and round trips: {all:?}");
    assert!(all[1].0 <= 12, "taking over reads the titles again");
    assert!(all[3].0 + 500 < all[2].0, "the collections are read again");
    assert!(all.iter().map(|(_, trips)| trips).sum::<usize>() <= 850);
}
