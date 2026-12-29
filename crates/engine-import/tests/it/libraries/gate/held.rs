//! What the old server hid stays hidden: judged by the rights an account really has in the end, title
//! by title, and only from answers that prove to be complete.

use engine_import::{Flavor, HttpReader, SrcCollection};

use super::*;

mod later;
mod measured;
mod unsaid;

/// "Filme" with the films F1 to Fn, there and here.
struct Films {
    _host: Host,
    store: Store,
    lib: Library,
    src: SrcDb,
}

fn films(n: u32) -> Films {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let lib = auto(&store, &host, "Filme", LibraryKind::Movies);
    let root = host.text("Filme");
    let mut src = source(vec![old(900, "Filme", LibraryKind::Movies, &[&root])]);
    let names: Vec<String> = (1..=n).map(|k| format!("F{k}")).collect();
    for (k, name) in (1..).zip(&names) {
        src.items
            .push(film_of(k, 900, &format!("{root}/{name}/{name}.mkv"), name));
    }
    let paths: Vec<String> = names.iter().map(|f| format!("{f}/{f}.mkv")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    there(&store, &lib, ItemKind::Movie, &paths);
    read_through(&store);
    src.scored = true;
    Films {
        _host: host,
        store,
        lib,
        src,
    }
}

impl Films {
    fn rate(&mut self, n: u32, text: &str, score: i64, sub: Option<i64>) {
        let mark = SrcMark {
            rating: Some(text.into()),
            score: Some(score),
            sub,
            tags: vec![],
        };
        self.src.marks.insert(id(n), mark);
    }

    fn import(&self) -> engine_import::Report {
        run_source(&self.store, &Ready(self.src.clone()), &opts(), None).unwrap()
    }

    fn sees(&self, who: &str, title: &str) -> bool {
        sees(&self.store, who, title)
    }
}

/// The limits the note `existing` names.
fn limits(r: &engine_import::Report, who: &str) -> Vec<&'static str> {
    let mut all = r.users.library_access.iter();
    let note = all.find(|n| n.user == who && n.reason == "existing");
    note.map(|n| n.limits.clone()).unwrap_or_default()
}

// ---- A: nothing opens ----

/// "All libraries" is a promise about libraries that come later. It is only given when every old one
/// came over and passed.
#[test]
fn all_libraries_waits_for_the_last_one() {
    let host = Host::new(&["Serien", "Filme"]);
    let store = Store::new();
    let shows = auto(&store, &host, "Serien", LibraryKind::Shows);
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    collection_folder(&jf, 901, "Serien", "tvshows", &[&host.text("Serien")]);
    jf_film(&jf, 1, 900, "A", &host.text("Filme/A/A.mkv"));
    jf_set(&jf, 1, "Tags", "Nicht für Lea");
    jf.user(1, "boss", None, true, None);
    jf.user(2, "lea", None, false, None);
    let tag = "INSERT INTO Preferences(Kind, UserId, Value) VALUES (0, ?1, 'nicht für lea')";
    jf.c.execute(tag, [guid(2)]).unwrap();
    read_through(&store);
    let r = run(&store, &jf.path, &opts()).unwrap();
    let p = policy(&store, "lea");
    assert!(!p.enable_all_folders);
    assert_eq!(p.enabled_folders, [shows.id]);
    assert_eq!(said(&r, "lea"), ["not_here", "hidden_missing"]);
    assert_eq!(r.users.library_access[0].library, "Filme");
    // The disk is there now, and nobody has looked at it for her.
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    there(&store, &l, ItemKind::Movie, &["A/A.mkv", "B/B.mkv"]);
    read_through(&store);
    assert!(!sees(&store, "lea", "A"));
    // The next import does, and now it is all of them.
    run(&store, &jf.path, &opts()).unwrap();
    assert!(!sees(&store, "lea", "A") && sees(&store, "lea", "B"));
    assert!(policy(&store, "lea").enable_all_folders);
    // Without any library here there is nothing to have all of.
    let empty = Store::new();
    run(&empty, &jf.path, &opts()).unwrap();
    assert!(!policy(&empty, "lea").enable_all_folders);
    assert!(policy(&empty, "boss").enable_all_folders);
}

/// The account was here before: it stays as it is, and the admin reads every limit it lacks.
#[test]
fn an_account_that_was_here_is_named_with_the_limits_it_lacks() {
    let mut f = films(3);
    f.rate(3, "FSK 18", 18, None);
    let mut lea = aged(1, "lea", 12);
    lea.block_unrated = vec!["Movie".into()];
    lea.rights.blocked_tags = vec!["x".into()];
    lea.perms.insert(7, false);
    f.src.users = vec![lea];
    user_here(&f.store, "Lea", Policy::default());
    let r = f.import();
    let said = limits(&r, "lea");
    for l in ["age", "unrated", "tags", "titles", "playback"] {
        assert!(said.contains(&l), "{l}: {said:?}");
    }
    assert_eq!(policy(&f.store, "Lea"), Policy::default());
    // With the same limits here there is nothing to say.
    let f2 = films(1);
    let mut src = f2.src.clone();
    src.users = vec![aged(1, "tim", 12)];
    let same = Policy {
        parental_rating: Some("FSK 12".into()),
        unrated_by_list: true,
        ..Policy::default()
    };
    user_here(&f2.store, "Tim", same);
    let r = run_source(&f2.store, &Ready(src), &opts(), None).unwrap();
    assert!(limits(&r, "tim").is_empty());
}

/// A second import counts with the limits the account has by then, not with the old server's.
#[test]
fn a_second_import_judges_by_the_limits_the_account_has() {
    for (change, now) in [
        ("none", None),
        ("milder", Some("FSK 18")),
        ("there", Some("FSK 12")),
    ] {
        let mut f = films(3);
        f.rate(1, "FSK 6", 6, None);
        f.rate(3, "FSK 18", 18, None);
        let limit = if change == "there" { 18 } else { 12 };
        f.src.users = vec![aged(1, "lea", limit)];
        LibraryRepo::set_state(&f.store, f.lib.id, &ScanState::Offline).unwrap();
        f.import();
        assert!(!f.sees("lea", "F1"));
        read_through(&f.store);
        let lea = UserRepo::by_name(&f.store, "lea").unwrap().unwrap();
        if change == "there" {
            // The old server got stricter in between.
            f.src.users = vec![aged(1, "lea", 12)];
        } else {
            let mut p = lea.policy.clone();
            p.parental_rating = now.map(str::to_owned);
            UserRepo::set_policy(&f.store, lea.id, p).unwrap();
        }
        let r = f.import();
        assert!(!f.sees("lea", "F3"), "{change}");
        assert!(limits(&r, "lea").contains(&"age"), "{change}: {r:?}");
        assert_eq!(f.sees("lea", "F1"), change == "there", "{change}");
    }
}

/// The rating here hides the title by itself. That is luck until it is locked: the metadata job, a
/// corrected id or another country replaces it.
#[test]
fn a_rating_that_hides_by_luck_is_locked() {
    let mut f = films(3);
    // Rated FSK 6 officially, FSK 16 by the old admin.
    f.rate(1, "FSK 16", 16, None);
    f.rate(2, "FSK 6", 6, None);
    f.src.users = vec![aged(1, "kid", 12)];
    refreshed(&f.store, "FSK 18");
    f.import();
    let check = |when: &str| {
        assert!(!f.sees("kid", "F1"), "{when}");
        assert!(f.sees("kid", "F2"), "{when}: she saw it there");
    };
    check("import");
    refreshed(&f.store, "FSK 0");
    check("metadata");
    assert!(f.import().is_noop());
}

fn fake(data: Data, product: &'static str) -> crate::common::fake_server::Running {
    start(Fake {
        data,
        mode: Mode::Normal,
        product,
        token: "tok",
        cap: 100,
        hits: Default::default(),
    })
}

const LIB: &str = "f137a2dd21bbc1b99aa5c0f6bf02a805";
const KID: &str = "11111111111141118111111111111111";

fn hexed(n: u32) -> String {
    guid(n).replace('-', "").to_lowercase()
}

/// A server with one library whose rows are given.
fn served(host: &Host, folder: &str, kind: &str, policy: Value, items: Vec<Value>) -> Data {
    Data {
        users: vec![
            json!({"Id": "21111111111141118111111111111111", "Name": "boss",
                "Policy": {"IsAdministrator": true}}),
            json!({"Id": KID, "Name": "kid", "Policy": policy}),
        ],
        folders: vec![json!({"Id": LIB, "Name": folder, "Type": "CollectionFolder"})],
        virtual_folders: Some(json!([{"Name": folder, "Locations": [host.text(folder)],
            "CollectionType": kind, "ItemId": LIB}])),
        items,
        ..Data::default()
    }
}

fn row(host: &Host, n: u32, ty: &str, path: &str) -> Value {
    let name = Path::new(path).file_stem().unwrap().to_string_lossy();
    json!({"Id": hexed(n), "Type": ty, "_lib": LIB, "Name": name, "Path": host.text(path)})
}

/// The server says 300 and stops at 250. Which films are missing nobody knows, so none of them is
/// "new": they stay hidden, and the admin reads why.
#[test]
fn a_list_that_breaks_off_is_not_complete() {
    let host = Host::new(&["Filme"]);
    for (cut, reason) in [(1, "hidden_titles"), (5, "unknown_titles")] {
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        let paths: Vec<String> = (1..=8 + cut).map(|n| format!("F{n}/F{n}.mkv")).collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        there(&store, &l, ItemKind::Movie, &paths);
        read_through(&store);
        let items = paths[..8].iter().zip(1..);
        let items = items.map(|(p, n)| row(&host, n, "Movie", &format!("Filme/{p}")));
        let mut data = served(
            &host,
            "Filme",
            "movies",
            json!({"MaxParentalRating": 12}),
            items.collect(),
        );
        data.withheld.insert(LIB.into(), cut);
        let s = fake(data, "Jellyfin Server");
        let reader = HttpReader::new(Flavor::Jellyfin, &s.url, "tok");
        let r = run_source(&store, &reader, &opts(), None).unwrap();
        for p in &paths[8..] {
            let name = p.split('/').next().unwrap();
            assert!(!sees(&store, "kid", name), "{cut} {name}");
        }
        assert_eq!(said(&r, "kid"), [reason, "not_listed"], "{cut}");
        assert_eq!(sees(&store, "kid", "F1"), cut == 1);
        assert!(sees(&store, "boss", "F9"));
    }
}

/// The album is tagged, its tracks are not: the server hides them all the same, and so does the
/// engine, the album included and with it a track that comes later.
#[test]
fn a_tag_on_an_album_hides_its_tracks() {
    let host = Host::new(&["Musik"]);
    let store = Store::new();
    let l = auto(&store, &host, "Musik", LibraryKind::Music);
    let track = |album: usize, n: u32, name: &str, dir: &str| {
        let parent = Some(engine_domain::ParentRef::InBatch(album));
        let mut t = up(&l, ItemKind::Track, name, None, name, parent);
        let mut f = file(&l, dir, &format!("{name}.mp3"), i64::from(n));
        f.kind = FileKind::Audio;
        t.files = vec![f];
        t
    };
    let batch = vec![
        up(&l, ItemKind::Album, "Laut", None, "laut", None),
        up(&l, ItemKind::Album, "Leise", None, "leise", None),
        track(0, 1, "L1", "Laut"),
        track(0, 2, "L2", "Laut"),
        track(1, 3, "S1", "Leise"),
    ];
    let ids = ItemRepo::upsert_batch(&store, batch).unwrap();
    read_through(&store);
    let mut items = vec![
        row(&host, 1, "Audio", "Musik/Laut/L1.mp3"),
        row(&host, 2, "Audio", "Musik/Laut/L2.mp3"),
        row(&host, 3, "Audio", "Musik/Leise/S1.mp3"),
        json!({"Id": hexed(9), "Type": "MusicAlbum", "_lib": LIB, "Name": "Laut", "Tags": ["explicit"]}),
    ];
    for t in &mut items[..2] {
        t["_hidden"] = json!([KID]);
    }
    let data = served(
        &host,
        "Musik",
        "music",
        json!({"BlockedTags": ["explicit"]}),
        items,
    );
    let s = fake(data, "Jellyfin Server");
    let reader = HttpReader::new(Flavor::Jellyfin, &s.url, "tok");
    let r = run_source(&store, &reader, &opts(), None).unwrap();
    for (t, seen) in [
        ("L1", false),
        ("L2", false),
        ("Laut", false),
        ("S1", true),
        ("Leise", true),
    ] {
        assert_eq!(sees(&store, "kid", t), seen, "{t}");
    }
    assert!(said(&r, "kid").is_empty());
    let parent = Some(engine_domain::ParentRef::Existing(ids[0]));
    let late = up(&l, ItemKind::Track, "L3", None, "L3", parent);
    ItemRepo::upsert_batch(&store, vec![late]).unwrap();
    assert!(!sees(&store, "kid", "L3"));
}

/// A group of films has a rating and tags of its own. The child may see the film in it, not the group.
#[test]
fn a_hidden_collection_stays_hidden() {
    let mut f = films(2);
    f.rate(1, "FSK 6", 6, None);
    let mark = |rating: Option<(&str, i64)>, tag: Option<&str>| SrcMark {
        rating: rating.map(|r| r.0.into()),
        score: rating.map(|r| r.1),
        sub: None,
        tags: tag.iter().map(|t| (*t).to_owned()).collect(),
    };
    for (n, name, m) in [
        (50, "Alt", mark(Some(("FSK 18", 18)), None)),
        (51, "Verboten", mark(None, Some("nichts für kinder"))),
        (52, "Offen", SrcMark::default()),
    ] {
        f.src.collections.push(SrcCollection {
            id: id(n),
            name: name.into(),
            members: vec![id(1)],
            mark: m,
        });
    }
    let mut kid = aged(1, "kid", 12);
    kid.rights.blocked_tags = vec!["Nichts für Kinder".into()];
    let mut boss = aged(2, "boss", 99);
    boss.max_rating = None;
    f.src.users = vec![kid, boss];
    // Also one that is here already when the limits come.
    let mut before = f.src.clone();
    before.users.clear();
    for early in [true, false] {
        if early {
            run_source(&f.store, &Ready(before.clone()), &opts(), None).unwrap();
        }
        f.import();
        for (c, seen) in [("Alt", false), ("Verboten", false), ("Offen", true)] {
            assert_eq!(f.sees("kid", c), seen, "{c}");
            assert!(f.sees("boss", c), "{c}");
        }
        assert!(f.sees("kid", "F1"));
        refreshed(&f.store, "FSK 0");
    }
}

/// A right that is missing or is anything else than every server writes it: nobody knows what the
/// person was kept from, so they get nothing, and the admin is told.
#[test]
fn a_policy_nobody_can_read_opens_nothing() {
    let host = Host::new(&["Filme"]);
    let good = json!({"EnableAllFolders": true, "EnabledFolders": [], "BlockUnratedItems": ["Movie"],
        "BlockedTags": [], "MaxParentalRating": null,
        "AccessSchedules": [{"DayOfWeek": "Weekend", "StartHour": 8.0, "EndHour": 20.5}]});
    let with = |k: &str, v: Value| {
        let mut p = good.clone();
        p[k] = v;
        p
    };
    let without = |k: &str| {
        let mut p = good.clone();
        p.as_object_mut().unwrap().remove(k);
        p
    };
    let odd = [
        with("MaxParentalRating", json!(12.0)),
        with("MaxParentalRating", json!("12")),
        with("MaxParentalRating", json!(-1)),
        without("EnableAllFolders"),
        with("EnableAllFolders", json!("false")),
        without("EnabledFolders"),
        without("BlockedTags"),
        with("BlockedTags", json!("horror")),
        with("BlockUnratedItems", json!(["Movie", "Hologram"])),
        with(
            "AccessSchedules",
            json!([{"DayOfWeek": "Someday", "StartHour": 1, "EndHour": 2}]),
        ),
        with(
            "AccessSchedules",
            json!([{"DayOfWeek": "Monday", "StartHour": 8, "EndHour": 25}]),
        ),
        json!({}),
        Value::Null,
    ];
    for (n, p) in [good.clone()].iter().chain(&odd).enumerate() {
        let store = Store::new();
        let l = auto(&store, &host, "Filme", LibraryKind::Movies);
        there(&store, &l, ItemKind::Movie, &["A/A.mkv"]);
        read_through(&store);
        let mut p = p.clone();
        if let Some(o) = p.as_object_mut() {
            o.insert("_as_it_is".into(), json!(true));
        }
        let items = vec![row(&host, 1, "Movie", "Filme/A/A.mkv")];
        let s = fake(
            served(&host, "Filme", "movies", p.clone(), items),
            "Jellyfin Server",
        );
        let reader = HttpReader::new(Flavor::Jellyfin, &s.url, "tok");
        let r = run_source(&store, &reader, &opts(), None).unwrap();
        let kid = policy(&store, "kid");
        assert_eq!(kid.can_see_library(l.id), n == 0, "{p}");
        let want: &[&str] = if n == 0 { &[] } else { &["rights_unknown"] };
        assert_eq!(said(&r, "kid"), want, "{p}");
        assert!(policy(&store, "boss").enable_all_folders);
    }
}

/// Neither the library list nor the files of "Privat" were answered. Its videos are missing from
/// what is known, so a strange one in "Filme" may be one of them.
#[test]
fn a_closed_library_that_was_not_listed_is_missing_too() {
    let mut f = films(6);
    f.src.folders.insert(id(901), "Privat".into());
    f.src.unlisted.insert(id(901));
    f.src.users = vec![limited("kid", &[900])];
    there(&f.store, &f.lib, ItemKind::Movie, &["Privat/Urlaub.mkv"]);
    let r = f.import();
    assert!(!f.sees("kid", "Urlaub") && f.sees("kid", "F1"));
    // The next one to come has no note of its own, so the gap itself is said.
    assert_eq!(said(&r, "kid"), ["hidden_titles", "not_listed"]);
    assert_eq!(r.users.library_access[0].titles, ["Urlaub"]);
}

/// Jellyfin 10.7 and 10.8 and Emby count from 1 to 10. Read as an age, "8" would hide nearly
/// everything, and on Emby it is not R either.
#[test]
fn limits_of_older_servers_keep_their_meaning() {
    // The database says it by its titles.
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &["/m"]);
    for (n, text, score) in [(1, "DE-12", 7), (2, "DE-16", 8), (3, "DE-18", 9)] {
        jf_film(&jf, n, 900, text, &format!("/m/{n}.mkv"));
        jf_set(&jf, n, "OfficialRating", text);
        jf_set(&jf, n, "InheritedParentalRatingValue", score);
    }
    jf.user(1, "teen", None, false, Some(8));
    let db = JellyfinReader::new(&jf.path).read().unwrap();
    assert_eq!(db.users[0].rating_label.as_deref(), Some("FSK 16"));
    // Emby: 8 is TV-14, 9 is R.
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    there(
        &store,
        &l,
        ItemKind::Movie,
        &["A/A.mkv", "B/B.mkv", "C/C.mkv", "Neu/Neu.mkv"],
    );
    read_through(&store);
    let mut items = Vec::new();
    for (n, name, rating) in [(1, "A", "FSK 12"), (2, "B", "R"), (3, "C", "Odd")] {
        let mut v = row(&host, n, "Movie", &format!("Filme/{name}/{name}.mkv"));
        v["OfficialRating"] = json!(rating);
        items.push(v);
    }
    items[1]["_hidden"] = json!([KID]);
    let policy = json!({"MaxParentalRating": 8});
    let s = fake(served(&host, "Filme", "movies", policy, items), "");
    // The fake server counts in ages; what it shows is given by hand.
    let reader = HttpReader::new(Flavor::Emby, &s.url, "tok");
    let db = reader.read().unwrap();
    assert_eq!(db.users[1].rating_label.as_deref(), Some("FSK 15"));
    // Emby only says the rating when it is asked for it.
    assert_eq!(db.marks[&id(1)].rating.as_deref(), Some("FSK 12"));
}

/// Jellyfin 10.7 does not list titles without naming a person.
#[test]
fn a_server_that_needs_a_person_is_asked_as_an_admin() {
    let host = Host::new(&["Filme"]);
    let items = vec![row(&host, 1, "Movie", "Filme/A/A.mkv")];
    let mut data = served(&host, "Filme", "movies", json!({}), items);
    data.needs_person = true;
    let s = fake(data, "Jellyfin Server");
    let db = HttpReader::new(Flavor::Jellyfin, &s.url, "tok").read();
    assert_eq!(db.unwrap().items.len(), 1);
}

// ---- B: nothing closes needlessly ----

/// The old server hid a film because it was not rated there. Here it gets a rating, before the import
/// or after it. The film stays hidden, the library is theirs, and there is nothing to tell.
#[test]
fn one_film_without_a_rating_does_not_close_the_library() {
    for rated_here in [true, false] {
        let mut f = films(5);
        for n in 1..=4 {
            f.rate(n, "FSK 6", 6, None);
        }
        let mut kid = aged(1, "kid", 12);
        kid.block_unrated = vec!["Movie".into()];
        f.src.users = vec![kid];
        if rated_here {
            refreshed(&f.store, "FSK 6");
        }
        for _ in 0..2 {
            let r = f.import();
            assert!(said(&r, "kid").is_empty(), "{:?}", r.users.library_access);
            assert!(f.sees("kid", "F1") && !f.sees("kid", "F5"));
            assert!(policy(&f.store, "kid").enable_all_folders);
            refreshed(&f.store, "FSK 6");
        }
    }
}

/// Two people with the same age limit, one stopped by its second half: a rating can not tell them
/// apart, so the film is only kept from the one.
#[test]
fn a_half_step_in_the_age_limit_hides_one_title_from_one_person() {
    let mut f = films(3);
    f.rate(1, "FSK 6", 6, None);
    f.rate(2, "TV-MA", 17, Some(1));
    f.rate(3, "TV-MA", 17, Some(1));
    let mut strict = aged(1, "strict", 17);
    strict.rights.max_sub_rating = Some(0);
    let mut teen = aged(2, "teen", 17);
    teen.rights.max_sub_rating = Some(1);
    f.src.users = vec![strict, teen];
    let r = f.import();
    for when in ["import", "metadata"] {
        assert!(!f.sees("strict", "F2") && f.sees("strict", "F1"), "{when}");
        assert!(f.sees("teen", "F2"), "{when}");
        refreshed(&f.store, "FSK 6");
    }
    assert!(said(&r, "strict").is_empty());
    // The tag that does it takes it away again.
    let p = policy(&f.store, "strict");
    assert_eq!(p.blocked_tags, ["hidden for strict"]);
}

/// Two films there, three here: the third is new and follows the engine's own rules.
#[test]
fn a_small_library_may_have_new_titles() {
    let mut f = films(2);
    f.rate(1, "FSK 6", 6, None);
    there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
    f.src.users = vec![limited("kid", &[900]), aged(2, "lea", 12)];
    let r = f.import();
    assert!(r.users.library_access.is_empty());
    assert!(f.sees("kid", "Neu") && f.sees("lea", "Neu"));
    refreshed(&f.store, "FSK 16");
    assert!(!f.sees("lea", "Neu") && f.sees("kid", "Neu"));
}

/// One film of a closed library of hundreds was moved in here: that is one film to hide, no reason
/// to close the library.
#[test]
fn a_single_foreign_title_is_hidden_alone() {
    let mut f = films(4);
    f.src
        .libraries
        .push(old(901, "Papa", LibraryKind::Movies, &["/papa"]));
    f.src.folders.insert(id(901), "Papa".into());
    for n in 20..30 {
        let path = format!("/papa/P{n}/P{n}.mkv");
        f.src.items.push(film_of(n, 901, &path, &format!("P{n}")));
    }
    there(&f.store, &f.lib, ItemKind::Movie, &["P20/P20.mkv"]);
    f.src.users = vec![limited("kid", &[900])];
    f.src.users[0].rights.deletion_folders = vec![id(900)];
    let r = f.import();
    assert!(!f.sees("kid", "P20") && f.sees("kid", "F1"));
    // Deleting is a right to the library as a whole.
    let p = policy(&f.store, "kid");
    assert!(p.enable_content_deletion_from_folders.is_empty());
    assert!(said(&r, "kid").contains(&"holds_more"));
    f.src.items.retain(|i| i.top_parent != Some(id(901)));
}
