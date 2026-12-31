//! The gate of `rights.rs`: a person with any limit gets a library here only when it is read to the
//! end and every title in it is known to have been visible to them on the old server.

use engine_domain::{
    DirRef, DirRepo, FileKind, MetaPatch, MetaRepo, NewUser, Policy, ScanState, UnratedItem,
};
use engine_import::{SrcFile, SrcMark, SrcUser};

use super::*;

mod held;
mod random;

const VIDEO: &str = "MediaBrowser.Controller.Entities.Video";
const TRACK: &str = "MediaBrowser.Controller.Entities.Audio.Audio";

/// Titles of `kind` at `folder/name.ext` below the library's first folder.
fn there(store: &Store, l: &Library, kind: ItemKind, paths: &[&str]) {
    let all = paths
        .iter()
        .map(|p| {
            let p = Path::new(p);
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            let dir = p.parent().unwrap().to_string_lossy().into_owned();
            let mut m = up(l, kind, &name, None, &p.to_string_lossy(), None);
            let mut f = file(l, &dir, &p.file_name().unwrap().to_string_lossy(), 1);
            f.kind = match kind {
                ItemKind::Track => FileKind::Audio,
                ItemKind::Photo => FileKind::Image,
                ItemKind::Book => FileKind::Book,
                _ => FileKind::Video,
            };
            m.files = vec![f];
            m
        })
        .collect();
    ItemRepo::upsert_batch(store, all).unwrap();
}

/// Whether the person sees the title, by the rules every list and every detail page uses.
fn sees(store: &Store, who: &str, title: &str) -> bool {
    let (p, t) = (policy(store, who), title.to_owned());
    let all: Vec<Id> = store
        .db()
        .read_blocking(move |c| {
            let mut st = c.prepare("SELECT id FROM item WHERE title = ?1").unwrap();
            let ids = st.query_map([t], |r| engine_db::sql::get_id(r, 0)).unwrap();
            Ok(ids.map(Result::unwrap).collect())
        })
        .unwrap();
    assert!(!all.is_empty(), "no title {title}");
    all.into_iter().any(|id| {
        let row = ItemRepo::by_id(store, id).unwrap().unwrap();
        let up = |id| ItemRepo::by_id(store, id).ok().flatten();
        p.can_see_inherited(&row, || engine_domain::inherited_rating(&row, up))
            && p.tags_allow(&ItemRepo::inherited_tags(store, id).unwrap())
    })
}

fn said(r: &engine_import::Report, who: &str) -> Vec<&'static str> {
    let all = r.users.library_access.iter();
    all.filter(|n| n.user == who).map(|n| n.reason).collect()
}

/// A child with all libraries and an age limit; titles without a rating stay visible (Jellyfin's
/// default).
fn aged(n: u32, name: &str, max: i64) -> SrcUser {
    let mut u = limited(name, &[]);
    u.id = id(7000 + n);
    u.perms = HashMap::from([(16, true)]);
    u.max_rating = Some(max);
    u
}

fn other(path: String, lib: u32, kind: ItemKind) -> SrcFile {
    SrcFile {
        id: None,
        path,
        kind,
        group: match kind {
            ItemKind::Track => UnratedItem::Music,
            ItemKind::Book | ItemKind::AudioBook => UnratedItem::Book,
            _ => UnratedItem::Other,
        },
        top_parent: Some(id(lib)),
        parent: None,
        of: None,
        mark: SrcMark::default(),
    }
}

/// The metadata job comes by and rates every title `rating`, as far as nothing holds against it.
fn refreshed(store: &Store, rating: &str) {
    let ids: Vec<Id> = store
        .db()
        .read_blocking(|c| {
            let mut st = c.prepare("SELECT id FROM item").unwrap();
            let ids = st.query_map([], |r| engine_db::sql::get_id(r, 0)).unwrap();
            Ok(ids.map(Result::unwrap).collect())
        })
        .unwrap();
    for i in ids {
        let patch = MetaPatch {
            official_rating: Some(rating.into()),
            tags: Some(vec!["heist".into()]),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(store, i, patch, 2).unwrap();
    }
}

fn user_here(store: &Store, name: &str, policy: Policy) -> Id {
    let new = NewUser {
        name: name.into(),
        password_hash: None,
        policy,
        now: 1,
    };
    UserRepo::create(store, new).unwrap().id
}

/// A Jellyfin 10.11 file with the columns that decide what a child sees.
fn jf_with_ratings(dir: &Path) -> Jf {
    let jf = Jf::create(dir);
    jf.c.execute_batch(
        "ALTER TABLE BaseItems ADD COLUMN OfficialRating TEXT;
         ALTER TABLE BaseItems ADD COLUMN CustomRating TEXT;
         ALTER TABLE BaseItems ADD COLUMN InheritedParentalRatingValue INTEGER;
         ALTER TABLE BaseItems ADD COLUMN InheritedParentalRatingSubValue INTEGER;
         ALTER TABLE BaseItems ADD COLUMN Tags TEXT;
         ALTER TABLE Users ADD COLUMN MaxParentalRatingSubScore INTEGER;",
    )
    .unwrap();
    jf
}

fn jf_film(jf: &Jf, n: u32, lib: u32, name: &str, path: &str) {
    jf.item(
        n,
        MOVIE,
        name,
        None,
        Some(path),
        Some("2025-01-01 00:00:00"),
    );
    jf.top_parent(n, lib);
}

fn jf_set(jf: &Jf, n: u32, column: &str, value: impl rusqlite::ToSql) {
    let set = match column {
        "OfficialRating" => "UPDATE BaseItems SET OfficialRating = ?2 WHERE Id = ?1",
        "CustomRating" => "UPDATE BaseItems SET CustomRating = ?2 WHERE Id = ?1",
        "InheritedParentalRatingValue" => {
            "UPDATE BaseItems SET InheritedParentalRatingValue = ?2 WHERE Id = ?1"
        }
        "InheritedParentalRatingSubValue" => {
            "UPDATE BaseItems SET InheritedParentalRatingSubValue = ?2 WHERE Id = ?1"
        }
        "Tags" => "UPDATE BaseItems SET Tags = ?2 WHERE Id = ?1",
        "OwnerId" => "UPDATE BaseItems SET OwnerId = ?2 WHERE Id = ?1",
        _ => panic!("no such column here: {column}"),
    };
    jf.c.execute(set, params![guid(n), value]).unwrap();
}

// ---- 1: ratings ----

/// Rated 18 on the old server and not at all here: the rating comes over before the metadata job
/// ran, and that job does not loosen it.
#[test]
fn a_rating_of_the_old_server_still_hides_the_title_here() {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    let films: [(&str, Option<&str>, Option<i64>); 7] = [
        ("Biene", Some("FSK 0"), Some(0)),
        ("Offen", None, None),
        ("Saw", Some("FSK 18"), Some(18)),
        ("Mad", Some("MA15+"), Some(15)),
        ("Hart", Some("R18+"), Some(18)),
        ("Krieg", Some("US:R"), Some(17)),
        // The engine can not read this one, the old server could.
        ("Fremd", Some("Xx-Oho"), Some(16)),
    ];
    let mut paths = Vec::new();
    for (n, (name, text, score)) in (1..).zip(films) {
        let rel = format!("{name}/{name}.mkv");
        jf_film(&jf, n, 900, name, &host.text(&format!("Filme/{rel}")));
        jf_set(&jf, n, "OfficialRating", text);
        jf_set(&jf, n, "InheritedParentalRatingValue", score);
        paths.push(rel);
    }
    // An admin made this one stricter by hand.
    jf_film(&jf, 20, 900, "Eigen", &host.text("Filme/Eigen/Eigen.mkv"));
    jf_set(&jf, 20, "OfficialRating", "FSK 6");
    jf_set(&jf, 20, "CustomRating", "FSK 16");
    jf_set(&jf, 20, "InheritedParentalRatingValue", 16);
    paths.push("Eigen/Eigen.mkv".into());
    jf.user(1, "boss", None, true, None);
    jf.user(2, "kid", None, false, Some(12));
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    there(&store, &l, ItemKind::Movie, &paths);
    read_through(&store);
    let r = run(&store, &jf.path, &opts()).unwrap();
    let check = |when: &str| {
        // What the account says about unrated titles stays.
        for ok in ["Biene", "Offen"] {
            assert!(sees(&store, "kid", ok), "{when}: {ok}");
        }
        for no in ["Saw", "Mad", "Hart", "Krieg", "Fremd", "Eigen"] {
            assert!(!sees(&store, "kid", no), "{when}: {no}");
            assert!(sees(&store, "boss", no), "{when}: {no}");
        }
    };
    check("after the import");
    assert!(said(&r, "kid").is_empty(), "{:?}", r.users.library_access);
    refreshed(&store, "FSK 6");
    check("after the metadata job");
}

/// The programming interface only gives the text. For one nobody can read, what the server shows the
/// person decides: a title it hides stays hidden here, whatever rating it gets later, and the rest
/// of the library is theirs.
#[test]
fn a_rating_nobody_can_read_follows_what_the_server_shows() {
    use engine_import::{Flavor, HttpReader};
    let host = Host::new(&["Filme"]);
    for (text, hidden) in [("AU-MA15+", true), ("Oho", true), ("Oho", false)] {
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        there(&store, &l, ItemKind::Movie, &["A/A.mkv", "B/B.mkv"]);
        read_through(&store);
        let lib = "f137a2dd21bbc1b99aa5c0f6bf02a805";
        let film = |n: &str, rating: &str| {
            let from: &[&str] = if n == "b" && hidden {
                &["11111111111141118111111111111111"]
            } else {
                &[]
            };
            json!({"_hidden": from, "Id": format!("{n}137a2dd21bbc1b99aa5c0f6bf02a805"), "Type": "Movie", "_lib": lib,
                "Name": n.to_uppercase(), "OfficialRating": rating,
                "Path": host.text(&format!("Filme/{0}/{0}.mkv", n.to_uppercase()))})
        };
        let s = start(Fake {
            data: Data {
                users: vec![
                    json!({"Id": "11111111111141118111111111111111", "Name": "kid",
                        "Policy": {"EnableAllFolders": true, "MaxParentalRating": 12}}),
                ],
                folders: vec![json!({"Id": lib, "Name": "Filme", "Type": "CollectionFolder"})],
                virtual_folders: Some(json!([{"Name": "Filme", "Locations": [host.text("Filme")],
                    "CollectionType": "movies", "ItemId": lib}])),
                items: vec![film("a", "FSK 6"), film("b", text)],
                ..Data::default()
            },
            mode: Mode::Normal,
            product: "Jellyfin Server",
            token: "tok",
            cap: 100,
            hits: Default::default(),
        });
        let reader = HttpReader::new(Flavor::Jellyfin, &s.url, "tok");
        let r = run_source(&store, &reader, &opts(), None).unwrap();
        assert_eq!(sees(&store, "kid", "B"), !hidden, "{text}");
        assert!(sees(&store, "kid", "A"), "{text}");
        assert!(said(&r, "kid").is_empty(), "{text}");
        refreshed(&store, "FSK 6");
        assert_eq!(sees(&store, "kid", "B"), !hidden, "{text}");
    }
}

/// Jellyfin 10.11 splits a score: the limit "17" may stop at a title rated 17 of a stricter kind.
#[test]
fn the_second_half_of_an_age_limit_counts() {
    for (sub, open) in [(1, true), (0, false)] {
        let host = Host::new(&["Filme"]);
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        there(&store, &l, ItemKind::Movie, &["A/A.mkv"]);
        read_through(&store);
        let dir = tempfile::tempdir().unwrap();
        let jf = jf_with_ratings(dir.path());
        collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
        jf_film(&jf, 1, 900, "A", &host.text("Filme/A/A.mkv"));
        jf_set(&jf, 1, "OfficialRating", "TV-MA");
        jf_set(&jf, 1, "InheritedParentalRatingValue", 17);
        jf_set(&jf, 1, "InheritedParentalRatingSubValue", 1);
        jf.user(2, "teen", None, false, Some(17));
        jf.c.execute(
            "UPDATE Users SET MaxParentalRatingSubScore = ?1",
            params![sub],
        )
        .unwrap();
        run(&store, &jf.path, &opts()).unwrap();
        assert_eq!(sees(&store, "teen", "A"), open, "{sub}");
    }
}

// ---- 2: tags ----

/// A blocked tag only blocks when the title has it here too; the one on a series counts for its
/// episodes.
#[test]
fn the_tags_a_person_is_kept_from_come_over() {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    there(&store, &l, ItemKind::Movie, &["A/A.mkv", "B/B.mkv"]);
    read_through(&store);
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    jf_film(&jf, 1, 900, "A", &host.text("Filme/A/A.mkv"));
    jf_film(&jf, 2, 900, "B", &host.text("Filme/B/B.mkv"));
    jf_set(&jf, 1, "Tags", "Lustig|Nicht für Lea");
    jf_set(&jf, 2, "Tags", "Kinder");
    for (n, name, kind, tag) in [(2, "lea", 0, "nicht für lea"), (3, "tim", 12, "kinder")] {
        jf.user(n, name, None, false, None);
        jf.c.execute(
            "INSERT INTO Preferences(Kind, UserId, Value) VALUES (?1, ?2, ?3)",
            params![kind, guid(n), tag],
        )
        .unwrap();
    }
    let r = run(&store, &jf.path, &opts()).unwrap();
    for who in ["lea", "tim"] {
        assert!(!sees(&store, who, "A"), "{who}");
        assert!(sees(&store, who, "B"), "{who}");
        assert!(said(&r, who).is_empty(), "{who}");
    }
    // A provider's own tags do not wash it away.
    let first: Id = store
        .db()
        .read_blocking(|c| {
            Ok(
                c.query_row("SELECT id FROM item WHERE title = 'A'", [], |r| {
                    engine_db::sql::get_id(r, 0)
                })
                .unwrap(),
            )
        })
        .unwrap();
    let patch = MetaPatch {
        tags: Some(vec!["heist".into()]),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&store, first, patch, 2).unwrap();
    assert!(!sees(&store, "lea", "A"));
}

// ---- 3: people who are here already ----

/// "All libraries" would open every library the take-over makes. Whoever was limited on the old
/// server, or is here, keeps what they see now.
#[test]
fn people_who_are_here_already_do_not_get_the_new_libraries() {
    for limited_here in [false, true] {
        let host = Host::new(&["Filme", "Privat"]);
        let store = Store::new();
        let film = auto(&store, &host, "Filme", LibraryKind::Movies);
        let kid = Policy {
            parental_rating: limited_here.then(|| "FSK 12".into()),
            ..Policy::default()
        };
        user_here(&store, "Lea", kid);
        user_here(&store, "papa", Policy::default());
        let mut src = source(vec![
            old(900, "Filme", LibraryKind::Movies, &[&host.text("Filme")]),
            old(901, "Privat", LibraryKind::Movies, &[&host.text("Privat")]),
        ]);
        src.items = vec![film_of(1, 901, &host.text("Privat/B/B.mkv"), "B")];
        host.file("Privat/B/B.mkv");
        let mut big = limited("papa", &[]);
        big.id = id(7009);
        big.perms = HashMap::from([(16, true)]);
        src.users = vec![big];
        if !limited_here {
            src.users.push(limited("lea", &[900]));
        }
        let later = LibrarySetup {
            first_run: false,
            ..setup(&host)
        };
        take_over(&store, &src, &later).unwrap();
        let private = libs(&store).pop().unwrap();
        assert_eq!(private.name, "Privat");
        let p = policy(&store, "Lea");
        assert!(!p.can_see_library(private.id), "{limited_here}: {p:?}");
        assert!(p.can_see_library(film.id), "{limited_here}");
        assert!(policy(&store, "papa").enable_all_folders);
        scanned(&store, &private, &[("B", "B")]);
        read_through(&store);
        let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
        assert!(!policy(&store, "Lea").can_see_library(private.id));
        assert!(!said(&r, "papa").contains(&"existing"));
        if !limited_here {
            // Her rights are as they were, not "no access".
            let why = said(&r, "lea");
            assert!(why.iter().all(|w| *w == "existing"), "{why:?}");
        }
    }
}

// ---- 4: libraries that are not read ----

/// A library that is not read to the end holds titles nobody knows yet. It stays closed, the report
/// says so, and the next import after the scan opens it.
#[test]
fn a_library_that_is_not_read_through_stays_closed_until_it_is() {
    for how in ["idle", "failed", "offline", "folder", "root", "gone"] {
        let host = Host::new(&["Filme"]);
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        let mut src = source(vec![old(
            900,
            "Filme",
            LibraryKind::Movies,
            &[&host.text("Filme")],
        )]);
        src.items = vec![film_of(1, 900, &host.text("Filme/A/A.mkv"), "A")];
        src.users = vec![person(1, "kid", &[900]), aged(2, "lea", 12)];
        if how != "gone" {
            scanned(&store, &l, &[("A", "A")]);
        }
        let state = |s: ScanState| LibraryRepo::set_state(&store, l.id, &s).unwrap();
        if !matches!(how, "idle" | "root") {
            read_through(&store);
        }
        match how {
            "failed" => state(ScanState::Failed {
                reason: "cancelled".into(),
            }),
            "offline" => state(ScanState::Offline),
            "folder" => {
                let d = DirRef {
                    library: l.id,
                    abs_path: host.at("Filme/Zu"),
                };
                let d = DirRepo::upsert(&store, &d, None, 1, 1, 0, 1).unwrap();
                DirRepo::mark_unreadable(&store, d.id, 2).unwrap();
            }
            // One of its folders was not there when the scan ran.
            "root" => {
                let stats = Default::default();
                state(ScanState::Done { stats });
            }
            _ => {}
        }
        let r = run_source(&store, &Ready(src.clone()), &opts(), None).unwrap();
        for who in ["kid", "lea"] {
            let p = policy(&store, who);
            assert!(!p.can_see_library(l.id), "{how} {who}");
            assert!(p.enable_content_deletion_from_folders.is_empty(), "{how}");
            assert!(said(&r, who).contains(&"not_read"), "{how} {who}: {r:?}");
        }
        // Read through at last; the same import once more.
        if how == "gone" {
            scanned(&store, &l, &[("A", "A")]);
        }
        store
            .db()
            .write_blocking(|tx| {
                tx.conn()
                    .execute("UPDATE dir SET unreadable_since = NULL", [])
                    .unwrap();
                Ok(())
            })
            .unwrap();
        read_through(&store);
        // Mama changed something here in between: hers to keep.
        let lea = UserRepo::by_name(&store, "lea").unwrap().unwrap();
        let mut hers = lea.policy.clone();
        hers.enabled_folders = vec![id(1)];
        UserRepo::set_policy(&store, lea.id, hers.clone()).unwrap();
        run_source(&store, &Ready(src), &opts(), None).unwrap();
        assert_eq!(policy(&store, "kid").enabled_folders, [l.id], "{how}");
        assert_eq!(policy(&store, "lea").enabled_folders, [id(1)], "{how}");
    }
}

// ---- 5 and 6: kinds the import does not bring over ----

/// "Privat" with home videos lies inside "Filme". Its few videos are not "a few new films".
#[test]
fn home_videos_inside_a_film_library_are_not_new_titles() {
    let host = Host::new(&["Filme/Privat"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    collection_folder(
        &jf,
        901,
        "Privat",
        "homevideos",
        &[&host.text("Filme/Privat")],
    );
    let mut paths = vec!["Privat/Urlaub.mkv".to_owned()];
    for n in 1..=6 {
        jf_film(
            &jf,
            n,
            900,
            &format!("F{n}"),
            &host.text(&format!("Filme/F{n}/F{n}.mkv")),
        );
        paths.push(format!("F{n}/F{n}.mkv"));
    }
    let video = host.text("Filme/Privat/Urlaub.mkv");
    jf.item(50, VIDEO, "Urlaub", None, Some(&video), None);
    jf.top_parent(50, 901);
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    there(&store, &l, ItemKind::Movie, &paths);
    read_through(&store);
    jf.user(2, "kid", None, false, None);
    jf.limit_user(2, &[900]);
    let r = run(&store, &jf.path, &opts()).unwrap();
    assert!(policy(&store, "kid").enabled_folders.is_empty());
    assert_eq!(said(&r, "kid"), ["holds_more"]);
    let note = serde_json::to_value(&r.users.library_access[0]).unwrap();
    assert_eq!(note["titles"], json!(["Urlaub"]));
}

/// Music, photos and books: every file counts, also when the import does not bring its kind over.
#[test]
fn music_photos_and_books_are_checked_like_films() {
    for (kind, lib, ext) in [
        (ItemKind::Track, LibraryKind::Music, "mp3"),
        (ItemKind::Photo, LibraryKind::Photos, "jpg"),
        (ItemKind::Book, LibraryKind::Books, "epub"),
        (ItemKind::Video, LibraryKind::Videos, "mp4"),
    ] {
        let host = Host::new(&["Alles"]);
        let store = Store::new();
        let l = auto(&store, &host, "Alles", lib);
        let mut src = source(vec![
            old(900, "Kinder", lib, &["/old/kinder"]),
            old(901, "Papa", lib, &["/old/papa"]),
        ]);
        let mut paths = Vec::new();
        for n in 0..6 {
            paths.push(format!("K{n}/{n}.{ext}"));
            let path = format!("/old/kinder/K{n}/{n}.{ext}");
            src.files.push(other(path, 900, kind));
        }
        paths.push(format!("P/p.{ext}"));
        src.files
            .push(other(format!("/old/papa/P/p.{ext}"), 901, kind));
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        there(&store, &l, kind, &paths);
        read_through(&store);
        src.users = vec![person(1, "kid", &[900]), person(2, "both", &[900, 901])];
        let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
        let p = policy(&store, "kid");
        assert!(p.enabled_folders.is_empty(), "{kind}");
        assert!(p.enable_content_deletion_from_folders.is_empty(), "{kind}");
        assert!(said(&r, "kid").contains(&"holds_more"), "{kind}");
        assert_eq!(policy(&store, "both").enabled_folders, [l.id], "{kind}");
    }
}

/// The database names every file, whatever its kind; an extra and a second version belong to
/// their film.
#[test]
fn the_database_reader_lists_every_file() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Musik", "music", &["/m"]);
    jf.item(1, TRACK, "One", None, Some("/m/a/1.mp3"), None);
    jf.top_parent(1, 900);
    jf_set(&jf, 1, "InheritedParentalRatingValue", 18);
    jf_film(&jf, 2, 900, "F", "/m/F/F.mkv");
    jf_film(&jf, 3, 900, "F", "/m/F/F uncut.mkv");
    jf_set(&jf, 3, "OwnerId", guid(2));
    let folder = "MediaBrowser.Controller.Entities.Audio.MusicAlbum";
    jf.item(4, folder, "a", None, Some("/m/a"), None);
    let db = JellyfinReader::new(&jf.path).read().unwrap();
    assert!(db.complete);
    let mut got: Vec<(&str, ItemKind, Option<Id>)> = db
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.kind, f.of))
        .collect();
    got.sort_by_key(|f| f.0);
    assert_eq!(
        got,
        [
            ("/m/F/F uncut.mkv", ItemKind::Movie, Some(id(2))),
            ("/m/a/1.mp3", ItemKind::Track, None),
        ]
    );
    let track = db.files.iter().find(|f| f.kind == ItemKind::Track).unwrap();
    assert_eq!(track.mark.score, Some(18));
}

// ---- 7: Emby ----

/// Emby can turn the tag list around ("only these") and hide single folders of a library.
#[test]
fn embys_reversed_tags_and_hidden_folders_are_understood() {
    use engine_import::{Flavor, HttpReader};
    let host = Host::new(&["Filme/Privat"]);
    let lib = "f137a2dd21bbc1b99aa5c0f6bf02a805";
    for (selectable, reason) in [(true, "holds_more"), (false, "hidden_folder")] {
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        there(
            &store,
            &l,
            ItemKind::Movie,
            &["A/A.mkv", "Privat/B/B.mkv", "C/C.mkv", "D/D.mkv"],
        );
        read_through(&store);
        let film = |n: &str, dir: &str, tags: Value| {
            json!({"Id": n, "Type": "Movie", "_lib": "4", "Name": n, "Tags": tags,
                "Path": host.text(&format!("Filme/{dir}{n}/{n}.mkv"))})
        };
        let person = |name: &str, n: u8, policy: Value| json!({"Id": format!("{n}1111111111141118111111111111111"), "Name": name, "Policy": policy});
        let s = start(Fake {
            data: Data {
                users: vec![
                    person(
                        "tags",
                        1,
                        json!({"EnableAllFolders": true, "BlockedTags": ["Kinder"], "IsTagBlockingModeInclusive": true}),
                    ),
                    person(
                        "sub",
                        2,
                        json!({"EnableAllFolders": true, "ExcludedSubFolders": [format!("{lib}_77")]}),
                    ),
                ],
                folders: vec![
                    json!({"Id": "4", "Guid": lib, "Name": "Filme", "Type": "CollectionFolder"}),
                ],
                virtual_folders: Some(json!([{"Name": "Filme", "Locations": [host.text("Filme")],
                    "CollectionType": "movies", "ItemId": "4", "Guid": lib}])),
                selectable: selectable.then(|| {
                    json!([{"Name": "Filme", "Id": "4", "Guid": lib, "SubFolders": [
                        {"Name": "Privat", "Id": "77", "Path": host.text("Filme/Privat")}]}])
                }),
                items: vec![
                    film("A", "", json!(["Kinder"])),
                    film("B", "Privat/", json!([])),
                    film("C", "", json!([])),
                    film("D", "", json!([])),
                ],
                ..Data::default()
            },
            mode: Mode::Normal,
            product: "",
            token: "tok",
            cap: 100,
            hits: Default::default(),
        });
        let reader = HttpReader::new(Flavor::Emby, &s.url, "tok");
        let r = run_source(&store, &reader, &opts(), None).unwrap();
        assert!(sees(&store, "tags", "A"), "{selectable}");
        assert!(!sees(&store, "tags", "B"), "{selectable}");
        assert!(!sees(&store, "sub", "B"), "{selectable}");
        assert!(said(&r, "sub").contains(&reason), "{:?}", said(&r, "sub"));
    }
}

// ---- 8 and 9: titles of a library they were not allowed to see ----

/// The film lies in "Kinder" and, uncut, in "Papa"; both folders are one library here, so it is one
/// title with two files.
#[test]
fn an_uncut_version_from_a_closed_library_is_not_given() {
    // Where the files lie here: as on the old server, or sorted anew so only the title says it.
    for moved in [false, true] {
        let host = Host::new(&["Filme"]);
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        let mut film = up(&l, ItemKind::Movie, "Rambo", None, "r", None);
        let (cut, uncut) = if moved {
            ("Neu/1.mkv", "Neu/2.mkv")
        } else {
            ("Rambo/Rambo.mkv", "Rambo/Rambo uncut.mkv")
        };
        film.files = [cut, uncut]
            .iter()
            .map(|p| {
                let (dir, name) = p.split_once('/').unwrap();
                file(&l, dir, name, 1)
            })
            .collect();
        film.provider_ids = vec![(engine_domain::Provider::Tmdb, "5".into())];
        ItemRepo::upsert_batch(&store, vec![film]).unwrap();
        read_through(&store);
        let mut src = source(vec![
            old(900, "Kinder", LibraryKind::Movies, &["/old/kinder"]),
            old(901, "Papa", LibraryKind::Movies, &["/old/papa"]),
        ]);
        src.items = vec![
            film_of(1, 900, "/old/kinder/Rambo/Rambo.mkv", "Rambo"),
            film_of(2, 901, "/old/papa/Rambo/Rambo uncut.mkv", "Rambo"),
        ];
        for i in &mut src.items {
            i.providers = vec![(engine_domain::Provider::Tmdb, "5".into())];
        }
        src.users = vec![person(1, "kid", &[900])];
        let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
        let p = policy(&store, "kid");
        assert!(p.enabled_folders.is_empty(), "{moved}");
        assert!(p.enable_content_deletion_from_folders.is_empty(), "{moved}");
        assert!(!said(&r, "kid").is_empty(), "{moved}");
    }
}

/// A film of "Papa" that matches nothing here is still his, not "new". Where his folder is this one,
/// the library stays closed. Where only a missing film of his gives it away, that one title stays
/// hidden, and the admin is told; nobody could delete it either.
#[test]
fn an_unmatched_title_of_a_closed_library_is_not_new() {
    an_unmatched_title("x9/x9.mkv", &["holds_more", "holds_more"]);
    an_unmatched_title(
        "Neu/Neu.mkv",
        &["hidden_titles", "hidden_missing", "unknown_titles"],
    );
}

fn an_unmatched_title(secret_here: &str, why: &[&str]) {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    let mut src = source(vec![
        old(900, "Kinder", LibraryKind::Movies, &["/old/kinder"]),
        old(901, "Papa", LibraryKind::Movies, &["/old/papa"]),
    ]);
    let mut paths = Vec::new();
    for n in 1..=8 {
        let name = format!("F{n}");
        src.items.push(film_of(
            n,
            900,
            &format!("/old/kinder/{name}/{name}.mkv"),
            &name,
        ));
        paths.push(format!("{name}/{name}.mkv"));
    }
    // Another name than here: only the file says it is the same.
    let mut secret = film_of(20, 901, "/old/papa/x9/x9.mkv", "Etwas ganz anderes");
    secret.year = Some(1999);
    src.items.push(secret);
    paths.push(secret_here.into());
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    there(&store, &l, ItemKind::Movie, &paths);
    read_through(&store);
    src.users = vec![person(1, "kid", &[900])];
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    let title = Path::new(secret_here).file_stem().unwrap();
    for _ in 0..2 {
        assert!(!sees(&store, "kid", title.to_str().unwrap()));
        assert_eq!(sees(&store, "kid", "F1"), why[0] == "hidden_titles");
        refreshed(&store, "FSK 0");
    }
    let p = policy(&store, "kid");
    assert!(p.enable_content_deletion_from_folders.is_empty());
    assert_eq!(said(&r, "kid"), why);
}

// ---- 10 and 11: a library inside another one ----

/// The inner library goes away: its folder does not fall to the outer one while somebody sees that
/// one who never saw the inner one. A library made from the folder opens it again.
#[test]
fn the_folder_of_a_deleted_inner_library_stays_closed() {
    for (kid_sees_all, closed) in [(false, true), (true, false)] {
        let host = Host::new(&["Filme/Privat"]);
        let store = Store::new();
        let outer = auto(&store, &host, "Filme", LibraryKind::Movies);
        let inner = auto(&store, &host, "Filme/Privat", LibraryKind::Movies);
        let p = Policy {
            enable_all_folders: kid_sees_all,
            enabled_folders: vec![outer.id],
            ..Policy::default()
        };
        user_here(&store, "kid", p);
        LibraryRepo::delete(&store, inner.id).unwrap();
        let want: &[PathBuf] = if closed {
            &[host.at("Filme/Privat")]
        } else {
            &[]
        };
        assert_eq!(LibraryRepo::closed_folders(&store).unwrap(), want);
        auto(&store, &host, "Filme/Privat", LibraryKind::Movies);
        assert!(LibraryRepo::closed_folders(&store).unwrap().is_empty());
    }
}

/// "Privat" was switched off on the old server, or the person left it out here: "Filme" around it
/// does not bring it in.
#[test]
fn a_switched_off_inner_library_does_not_come_in_through_the_outer_one() {
    for deselected in [false, true] {
        let host = Host::new(&["Filme/Privat"]);
        let store = Store::new();
        auto(&store, &host, "Filme", LibraryKind::Movies);
        let mut private = old(
            901,
            "Privat",
            LibraryKind::Movies,
            &[&host.text("Filme/Privat")],
        );
        private.enabled = deselected;
        let mut src = source(vec![
            old(900, "Filme", LibraryKind::Movies, &[&host.text("Filme")]),
            private,
        ]);
        src.items = vec![
            film_of(1, 900, &host.text("Filme/A/A.mkv"), "A"),
            film_of(2, 901, &host.text("Filme/Privat/B/B.mkv"), "B"),
        ];
        host.file("Filme/A/A.mkv");
        host.file("Filme/Privat/B/B.mkv");
        let with = LibrarySetup {
            leave_out: if deselected { vec![id(901)] } else { vec![] },
            ..setup(&host)
        };
        let (r, scan) = take_over(&store, &src, &with).unwrap();
        assert_eq!(
            LibraryRepo::closed_folders(&store).unwrap(),
            [host.at("Filme/Privat")]
        );
        assert_eq!(r.libraries[1].with, ["Filme"]);
        let l = libs(&store).remove(0);
        // Boot may have read it already.
        assert!(scan.contains(&l.id));
        // Even if the scan had not left it out, nobody with a limit would get it.
        scanned(&store, &l, &[("A", "A"), ("Privat/B", "B")]);
        read_through(&store);
        src.users = vec![person(1, "kid", &[900]), aged(2, "lea", 12)];
        run_source(&store, &Ready(src), &opts(), None).unwrap();
        assert!(!sees(&store, "kid", "B"), "{deselected}");
        // Lea saw "Privat" there; it is only the person here who does not want it.
        assert_eq!(sees(&store, "lea", "B"), deselected);
    }
}

// ---- The normal case ----

/// A plain Jellyfin with films, series and music, a child with two of the three libraries and one
/// with an age limit. A few titles came in since. Everybody has what they had, without a word but the
/// names of the new ones they see.
#[test]
fn a_plain_server_comes_over_without_a_word() {
    let host = Host::new(&["Filme", "Serien", "Musik"]);
    let store = Store::new();
    for (f, k) in [
        ("Filme", LibraryKind::Movies),
        ("Serien", LibraryKind::Shows),
        ("Musik", LibraryKind::Music),
    ] {
        auto(&store, &host, f, k);
    }
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    // The old server saw the disk at another place.
    collection_folder(&jf, 900, "Filme", "movies", &["/data/Filme"]);
    collection_folder(&jf, 901, "Serien", "tvshows", &["/data/Serien"]);
    collection_folder(&jf, 902, "Musik", "music", &["/data/Musik"]);
    let mut films = Vec::new();
    for n in 1..=8 {
        let rel = format!("F{n} (2001)/F{n} (2001).mkv");
        let path = format!("/data/Filme/{rel}");
        jf_film(&jf, n, 900, &format!("F{n}"), &path);
        jf_set(&jf, n, "OfficialRating", "FSK 6");
        jf_set(&jf, n, "InheritedParentalRatingValue", 6);
        films.push(rel);
    }
    jf_set(&jf, 8, "OfficialRating", "FSK 18");
    jf_set(&jf, 8, "InheritedParentalRatingValue", 18);
    jf.item(40, SERIES, "Show", None, Some("/data/Serien/Show"), None);
    jf.top_parent(40, 901);
    let mut shows = Vec::new();
    for n in 1..=4u32 {
        let rel = format!("Show/Season 1/Show S01E0{n}.mkv");
        let path = format!("/data/Serien/{rel}");
        jf.episode(40 + n, 40, 1, n.into(), &format!("E{n}"), Some(&path));
        jf.top_parent(40 + n, 901);
        shows.push(rel);
    }
    let mut songs = Vec::new();
    for n in 1..=9u32 {
        let rel = format!("Band/Album/0{n}.mp3");
        let path = format!("/data/Musik/{rel}");
        jf.item(60 + n, TRACK, &format!("T{n}"), None, Some(&path), None);
        jf.top_parent(60 + n, 902);
        songs.push(rel);
    }
    jf.user(1, "boss", None, true, None);
    jf.user(2, "lea", None, false, None);
    jf.limit_user(2, &[900, 902]);
    jf.user(3, "tim", None, false, Some(12));
    jf.user(4, "mama", None, false, None);
    // New since the copy was made.
    films.push("Neu (2026)/Neu (2026).mkv".into());
    shows.push("Show/Season 1/Show S01E05.mkv".into());
    songs.push("Band/Album/10.mp3".into());
    for (dir, list) in [("Filme", &films), ("Serien", &shows), ("Musik", &songs)] {
        for p in list {
            host.file(&format!("{dir}/{p}"));
        }
    }
    let src = JellyfinReader::new(&jf.path).read().unwrap();
    let (r, _) = go(&store, &src, &host);
    assert!(r.libraries.iter().all(|l| l.action != "skip"));
    assert!(LibraryRepo::closed_folders(&store).unwrap().is_empty());
    let by = |n: &str| libs(&store).into_iter().find(|l| l.name == n).unwrap();
    let text = |v: &[String]| -> Vec<String> { v.to_vec() };
    for (name, kind, list) in [
        ("Filme", ItemKind::Movie, text(&films)),
        ("Serien", ItemKind::Episode, text(&shows)),
        ("Musik", ItemKind::Track, text(&songs)),
    ] {
        let list: Vec<&str> = list.iter().map(String::as_str).collect();
        there(&store, &by(name), kind, &list);
    }
    read_through(&store);
    let r = run(&store, &jf.path, &opts()).unwrap();
    let notes = r.users.library_access.iter();
    let notes: Vec<_> = notes
        .map(|n| (&*n.user, n.reason, n.titles.join(", ")))
        .collect();
    let want = [
        ("lea", "not_known", "10, Neu (2026)".to_owned()),
        ("tim", "not_known", "10, Neu (2026), Show S01E05".to_owned()),
    ];
    assert_eq!(notes, want);
    let mut lea = policy(&store, "lea").enabled_folders;
    let mut want = vec![by("Filme").id, by("Musik").id];
    lea.sort();
    want.sort();
    assert_eq!(lea, want);
    assert!(sees(&store, "lea", "Neu (2026)"));
    assert!(policy(&store, "mama").enable_all_folders);
    let tim = policy(&store, "tim");
    assert!(tim.enable_all_folders);
    assert!(sees(&store, "tim", "F1 (2001)"));
    assert!(!sees(&store, "tim", "F8 (2001)"));
    // Once more: nothing to do.
    assert!(run(&store, &jf.path, &opts()).unwrap().is_noop());
}

// ---- Languages ----

/// Films name German, shows and music nothing, the server says English: only the films are German.
/// "They all name the same one" needs all of them, and only those that come over.
#[test]
fn a_library_without_a_language_follows_the_old_server() {
    let host = Host::new(&["Filme", "Serien", "Privat"]);
    let run = |set: &dyn Fn(&mut Vec<SrcLibrary>), leave_out: Vec<Id>| {
        let store = Store::new();
        let mut all = vec![
            old(900, "Filme", LibraryKind::Movies, &[&host.text("Filme")]),
            old(901, "Serien", LibraryKind::Shows, &[&host.text("Serien")]),
            old(902, "Privat", LibraryKind::Movies, &[&host.text("Privat")]),
        ];
        all[0].language = Some("de".into());
        all[0].country = Some("DE".into());
        set(&mut all);
        let mut src = source(all);
        src.language = Some("en".into());
        src.country = Some("US".into());
        let with = LibrarySetup {
            leave_out,
            ..setup(&host)
        };
        take_over(&store, &src, &with).unwrap();
        let own: Vec<_> = libs(&store)
            .into_iter()
            .map(|l| (l.name, l.language, l.country))
            .collect();
        (
            setting(&store, "metadata.language"),
            setting(&store, "metadata.country"),
            own,
        )
    };
    let lib = |n: &str, own: Option<(&str, &str)>| {
        let own = own.map(|(l, c)| (l.to_owned(), c.to_owned()));
        let (l, c) = own.unzip();
        (n.to_owned(), l, c)
    };
    // Privat is switched off and says nothing about the server.
    let (l, c, own) = run(&|a| a[2].enabled = false, vec![]);
    assert_eq!((l, c), (Some(json!("en")), Some(json!("US"))));
    assert_eq!(own, [lib("Filme", Some(("de", "DE"))), lib("Serien", None)]);
    let german = |l: &mut SrcLibrary| {
        l.language = Some("de".into());
        l.country = Some("DE".into());
    };
    // Everything that comes over is German; what stays behind does not matter.
    for (off, leave) in [(true, vec![]), (false, vec![id(902)])] {
        let set = move |a: &mut Vec<SrcLibrary>| {
            german(&mut a[1]);
            a[2].enabled = !off;
        };
        let (l, c, own) = run(&set, leave);
        assert_eq!((l, c), (Some(json!("de")), Some(json!("DE"))), "{off}");
        assert_eq!(own, [lib("Filme", None), lib("Serien", None)], "{off}");
    }
    // One language, two countries: each keeps its own.
    let set = move |a: &mut Vec<SrcLibrary>| {
        german(&mut a[1]);
        a[1].country = Some("AT".into());
        a[2].enabled = false;
    };
    let (l, _, own) = run(&set, vec![]);
    assert_eq!(l, Some(json!("de")));
    assert_eq!(
        own,
        [
            lib("Filme", Some(("de", "DE"))),
            lib("Serien", Some(("de", "AT")))
        ]
    );
}

// ---- A second scan that finds nothing new ----

/// "Musik" and "Serien" are read; now both are scanned once more. Nothing in "Musik" changed, so its
/// scan stays at 0 of 0 until the episodes of "Serien" are probed, which takes hours.
fn scanned_again(store: &Store, host: &Host) -> (SrcDb, Id) {
    let mut src = source(vec![
        old(900, "Musik", LibraryKind::Music, &[&host.text("Musik")]),
        old(901, "Serien", LibraryKind::Shows, &[&host.text("Serien")]),
    ]);
    src.items = vec![film_of(1, 901, &host.text("Serien/A/A.mkv"), "A")];
    src.users = vec![person(1, "kid", &[901]), aged(2, "lea", 12)];
    host.file("Serien/A/A.mkv");
    go(store, &src, host);
    let all = libs(store);
    let by = |name: &str| all.iter().find(|l| l.name == name).unwrap();
    let music = by("Musik");
    there(store, music, ItemKind::Track, &["B/One.mp3", "B/Two.mp3"]);
    scanned(store, by("Serien"), &[("A", "A")]);
    read_through(store);
    sql(store, "UPDATE dir SET fingerprint = 7");
    sql(store, "UPDATE file SET probe_tier = 2 WHERE kind = 'audio'");
    let state = |id: Id, s: ScanState| LibraryRepo::set_state(store, id, &s).unwrap();
    state(by("Serien").id, ScanState::Probing { done: 1, total: 9 });
    state(music.id, ScanState::Parsing { done: 0, total: 0 });
    (src, music.id)
}

fn sql(store: &Store, text: &'static str) {
    let run = store.db().write_blocking(move |tx| {
        tx.conn().execute_batch(text).unwrap();
        Ok(())
    });
    run.unwrap();
}

#[test]
fn a_second_scan_without_anything_new_holds_nobody_up() {
    for dry_run in [true, false] {
        let host = Host::new(&["Musik", "Serien"]);
        let store = Store::new();
        let (src, _) = scanned_again(&store, &host);
        assert!(!waits_for_scan(&store).unwrap());
        // The rights see it the same way, in the preview too.
        let mut src = src;
        src.users[0] = person(1, "kid", &[900, 901]);
        let o = Options { dry_run, ..opts() };
        let r = run_source(&store, &Ready(src), &o, None).unwrap();
        assert!(!said(&r, "kid").contains(&"not_read"), "{r:?}");
    }
}

/// 0 of 0 says nothing by itself: whatever may still bring titles or their tags is waited for.
#[test]
fn nothing_to_parse_is_no_proof_that_a_library_is_read() {
    for (why, text) in [
        // A first scan that did not note all folders: "Musik" has one more than is known.
        (
            "first",
            "UPDATE library SET last_scan_at = NULL; \
             UPDATE dir SET num_subdirs = 2 WHERE path LIKE '%/Musik'; \
             UPDATE dir SET parent_id = (SELECT id FROM dir WHERE path LIKE '%/Musik') WHERE path LIKE '%/Musik/B'",
        ),
        // A folder that was added, or was not there, is not noted yet.
        ("folder", "DELETE FROM dir WHERE path LIKE '%/Musik'"),
        (
            "gone",
            "UPDATE dir SET missing_since = 5 WHERE path LIKE '%/Musik'",
        ),
        (
            "shut",
            "UPDATE dir SET unreadable_since = 5 WHERE path LIKE '%/Musik'",
        ),
        // Folders that have to be read again: another kind, other naming rules, a failed title.
        (
            "again",
            "UPDATE dir SET fingerprint = 0 WHERE path LIKE '%/Musik/B'",
        ),
    ] {
        let host = Host::new(&["Musik", "Serien"]);
        let store = Store::new();
        let (src, music) = scanned_again(&store, &host);
        sql(&store, text);
        assert!(waits_for_scan(&store).unwrap(), "{why}");
        let mut src = src;
        src.users[0] = person(1, "kid", &[900, 901]);
        run_source(&store, &Ready(src), &opts(), None).unwrap();
        assert!(!policy(&store, "kid").can_see_library(music), "{why}");
    }
}

/// While the songs are read for their tags the scan still walks: also in a library that was read before.
#[test]
fn songs_that_are_being_read_are_waited_for() {
    let host = Host::new(&["Musik", "Serien"]);
    let store = Store::new();
    let (_, music) = scanned_again(&store, &host);
    for s in [
        ScanState::Walking { dirs_seen: 9 },
        ScanState::Parsing { done: 0, total: 2 },
    ] {
        LibraryRepo::set_state(&store, music, &s).unwrap();
        assert!(waits_for_scan(&store).unwrap(), "{s:?}");
    }
}

/// A song that cannot be read keeps `probe_tier` 0 for good. Its title stands since the scan tried, and
/// another try does not change it: it holds up nobody, like any other file that failed.
#[test]
fn a_song_nobody_can_read_holds_nobody_up() {
    let host = Host::new(&["Musik", "Serien"]);
    let store = Store::new();
    let (src, _) = scanned_again(&store, &host);
    sql(
        &store,
        "UPDATE file SET probe_tier = 0 WHERE name = 'Two.mp3'",
    );
    assert!(!waits_for_scan(&store).unwrap());
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    assert!(!said(&r, "kid").contains(&"not_read"), "{r:?}");
}

/// The first scan never came to its end, but all it had to store is there: an empty library waits for
/// the files of the others only to say so, and after a hard stop the titles are stored already.
#[test]
fn a_first_scan_that_has_everything_holds_nobody_up() {
    for (why, text) in [
        (
            "empty",
            "DELETE FROM file WHERE kind = 'audio'; DELETE FROM track; \
             DELETE FROM item WHERE kind = 'track'; DELETE FROM dir WHERE path LIKE '%/Musik/B'",
        ),
        (
            "stopped",
            "UPDATE dir SET num_subdirs = 1 WHERE path LIKE '%/Musik'; \
             UPDATE dir SET parent_id = (SELECT id FROM dir WHERE path LIKE '%/Musik') WHERE path LIKE '%/Musik/B'",
        ),
    ] {
        let host = Host::new(&["Musik", "Serien"]);
        let store = Store::new();
        let (src, _) = scanned_again(&store, &host);
        sql(&store, "UPDATE library SET last_scan_at = NULL");
        sql(&store, text);
        assert!(!waits_for_scan(&store).unwrap(), "{why}");
        let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
        assert!(!said(&r, "kid").contains(&"not_read"), "{why}: {r:?}");
        // The folder itself is not noted before everything in it is stored.
        sql(&store, "DELETE FROM dir WHERE path LIKE '%/Musik'");
        assert!(waits_for_scan(&store).unwrap(), "{why}");
    }
}
