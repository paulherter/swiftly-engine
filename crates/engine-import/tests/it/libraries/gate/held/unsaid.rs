//! What cannot be carried over is hidden or said: rights of another old server, titles that match
//! nothing here, versions the list does not name, groups the engine sorts differently.

use super::*;

/// The note about titles hidden there that are nowhere to be found here.
pub(super) fn missing(r: &engine_import::Report, who: &str) -> Vec<String> {
    let mut all = r.users.library_access.iter();
    let note = all.find(|n| n.user == who && n.reason == "hidden_missing");
    note.map(|n| n.titles.clone()).unwrap_or_default()
}

// ---- Rights belong to the old server they came from ----

/// Jellyfin kept the child out of "Papa". An Emby with an account of the same name that has no limit,
/// or a Plex copy that says nothing about rights, changes nothing about that, however often it comes.
#[test]
fn a_second_old_server_does_not_replace_the_rights_of_the_first() {
    for unknown in [false, true] {
        let mut f = films(2);
        let papa = Host::new(&["Papa"]);
        let l = auto(&f.store, &papa, "Papa", LibraryKind::Movies);
        there(&f.store, &l, ItemKind::Movie, &["P1/P1.mkv"]);
        read_through(&f.store);
        let root = papa.text("Papa");
        f.src
            .libraries
            .push(old(901, "Papa", LibraryKind::Movies, &[&root]));
        f.src.folders.insert(id(901), "Papa".into());
        f.src
            .items
            .push(film_of(20, 901, &format!("{root}/P1/P1.mkv"), "P1"));
        f.src.server_id = Some("jellyfin".into());
        f.src.users = vec![limited("kid", &[900])];
        let mut other = f.src.clone();
        other.server_id = Some("emby".into());
        other.users = vec![aged(9, "Kid", 0)];
        other.users[0].max_rating = None;
        other.users[0].rights.unknown = unknown;
        f.import();
        let first = policy(&f.store, "kid");
        assert!(f.sees("kid", "F1") && !f.sees("kid", "P1"));
        for n in 1..=3 {
            let r = run_source(&f.store, &Ready(other.clone()), &opts(), None).unwrap();
            assert_eq!(policy(&f.store, "kid"), first, "{unknown} {n}");
            assert_eq!(r.users.rights_updated, 0, "{unknown} {n}");
        }
        // The first one still counts: it opened another library in between.
        f.src.users = vec![limited("kid", &[900, 901])];
        f.import();
        assert!(f.sees("kid", "P1"), "{unknown}");
    }
}

/// Plex counts its people from 1 on every server, so the same id is no proof.
#[test]
fn the_same_id_on_another_server_is_somebody_else() {
    let mut f = films(1);
    f.src.server_id = Some("one".into());
    f.src.users = vec![limited("kid", &[])];
    f.import();
    assert!(!f.sees("kid", "F1"));
    f.src.server_id = Some("two".into());
    f.src.users = vec![limited("kid", &[900])];
    f.import();
    f.import();
    assert!(!f.sees("kid", "F1"));
}

// ---- Groups of "hide while unrated" ----

/// Every group hides what Jellyfin puts into it, also a title that comes later.
#[test]
fn unrated_books_clips_trailers_and_groups_are_hidden_like_there() {
    const BOOK: &str = "MediaBrowser.Controller.Entities.Book";
    const CLIP: &str = "MediaBrowser.Controller.Entities.MusicVideo";
    const TRAILER: &str = "MediaBrowser.Controller.Entities.Trailer";
    for (block, ty, lib, kind) in [
        ("Book", BOOK, LibraryKind::Books, ItemKind::Book),
        ("Music", CLIP, LibraryKind::Videos, ItemKind::Video),
        ("Trailer", TRAILER, LibraryKind::Videos, ItemKind::Video),
        ("Other", VIDEO, LibraryKind::Photos, ItemKind::Video),
    ] {
        let host = Host::new(&["Dinge"]);
        let store = Store::new();
        let l = auto(&store, &host, "Dinge", lib);
        let paths = ["A/A.epub", "B/B.epub", "C/C.epub", "D/D.epub"];
        there(&store, &l, kind, &paths[..3]);
        read_through(&store);
        let dir = tempfile::tempdir().unwrap();
        let jf = jf_with_ratings(dir.path());
        collection_folder(&jf, 900, "Dinge", "books", &[&host.text("Dinge")]);
        for (n, p) in (1..).zip(&paths[..3]) {
            jf.item(
                n,
                ty,
                "x",
                None,
                Some(&host.text(&format!("Dinge/{p}"))),
                None,
            );
            jf.top_parent(n, 900);
        }
        jf_set(&jf, 1, "OfficialRating", "FSK 0");
        jf_set(&jf, 1, "InheritedParentalRatingValue", 0);
        jf.user(1, "boss", None, true, None);
        jf.user(2, "kid", None, false, None);
        jf.limits(2, block, 0);
        run(&store, &jf.path, &opts()).unwrap();
        assert!(sees(&store, "kid", "A"), "{block}: it had a rating");
        assert!(!sees(&store, "kid", "B"), "{block}");
        there(&store, &l, kind, &paths[3..]);
        assert!(!sees(&store, "kid", "D"), "{block}: a later one");
        assert!(sees(&store, "boss", "B") && sees(&store, "boss", "D"));
    }
}

/// A group of films is one of the films: "hide films without a rating" hides it when it has none.
#[test]
fn an_unrated_collection_goes_with_the_films() {
    let mut f = films(2);
    f.rate(1, "FSK 6", 6, None);
    for (n, name, rating) in [(50, "Ohne", None), (51, "Mit", Some(("FSK 6", 6)))] {
        f.src.collections.push(SrcCollection {
            id: id(n),
            name: name.into(),
            members: vec![id(1)],
            mark: SrcMark {
                rating: rating.map(|r: (&str, i64)| r.0.into()),
                score: rating.map(|r| r.1),
                ..SrcMark::default()
            },
        });
    }
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.block_unrated = vec!["Movie".into()];
    let mut lea = aged(2, "lea", 0);
    lea.max_rating = None;
    lea.block_unrated = vec!["Other".into()];
    f.src.users = vec![kid, lea];
    f.import();
    assert!(!f.sees("kid", "Ohne"));
    assert!(f.sees("kid", "Mit") && f.sees("lea", "Mit"));
}

#[test]
fn every_unrated_group_names_its_kinds() {
    for (group, kind) in [
        (UnratedItem::Movie, ItemKind::Collection),
        (UnratedItem::Book, ItemKind::Book),
        (UnratedItem::Book, ItemKind::AudioBook),
        (UnratedItem::Music, ItemKind::Video),
        (UnratedItem::Trailer, ItemKind::Extra),
        (UnratedItem::Other, ItemKind::Photo),
        (UnratedItem::Other, ItemKind::Video),
    ] {
        assert!(group.kinds().contains(&kind), "{group:?} {kind:?}");
    }
}

// ---- Titles hidden there that match nothing here ----

pub(super) fn tagged(tags: &[&str]) -> SrcMark {
    SrcMark {
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        ..SrcMark::default()
    }
}

/// The film the child was kept from was renamed before the move. Whatever is new here may be it.
#[test]
fn a_new_title_may_be_the_hidden_one_with_another_name() {
    let mut f = films(4);
    f.src.items.iter_mut().find(|i| i.id == id(4)).unwrap().path = f.src.items[0]
        .path
        .as_ref()
        // Not every "F1": the random folder above may have it in its name.
        .map(|p| p.replace("/F1/F1.mkv", "/Saw 2004/Saw 2004.mkv"));
    f.src.items[3].name = "Saw 2004".into();
    f.src.marks.insert(id(4), tagged(&["horror"]));
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["horror".into()];
    let mut lea = aged(2, "lea", 0);
    lea.max_rating = None;
    lea.rights.blocked_tags = vec!["laut".into()];
    f.src.users = vec![kid, lea];
    let r = f.import();
    assert!(!f.sees("kid", "F4") && f.sees("kid", "F1"));
    assert_eq!(missing(&r, "kid"), ["Saw 2004"]);
    // Nothing was hidden from this one.
    assert!(f.sees("lea", "F4"));
    assert!(said(&r, "lea").is_empty());
}

/// It is not here at all. When it comes the engine does not know it, so the admin has to: also for
/// an account that was here before.
#[test]
fn a_hidden_title_that_is_not_here_is_named() {
    let mut f = films(3);
    let lost = film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw");
    f.src.items.push(lost);
    f.src.marks.insert(id(9), tagged(&["horror"]));
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["horror".into()];
    let mut early = kid.clone();
    (early.id, early.name) = (id(7100), "early".into());
    f.src.users = vec![kid, early];
    user_here(&f.store, "early", Policy::default());
    let r = f.import();
    for who in ["kid", "early"] {
        assert_eq!(missing(&r, who), ["Saw"], "{who}");
        assert!(f.sees(who, "F1"), "{who}");
    }
    assert_eq!(policy(&f.store, "early"), Policy::default());
}

// ---- Further versions ----

/// A film in two folders is one row there. The list names only one file; the other one is asked for.
#[test]
fn every_file_of_a_film_is_known_over_the_programming_interface() {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    let paths = ["A/A.mkv", "Saw/Saw.mkv", "Uncut/Uncut.mkv"];
    there(&store, &l, ItemKind::Movie, &paths);
    read_through(&store);
    let mut saw = row(&host, 2, "Movie", "Filme/Saw/Saw.mkv");
    saw["Tags"] = json!(["horror"]);
    saw["MediaSources"] = json!([
        {"Id": hexed(2), "Path": host.text("Filme/Saw/Saw.mkv")},
        {"Id": hexed(3), "Path": host.text("Filme/Uncut/Uncut.mkv")},
    ]);
    let items = vec![row(&host, 1, "Movie", "Filme/A/A.mkv"), saw];
    let rights = json!({"BlockedTags": ["horror"]});
    let s = fake(
        served(&host, "Filme", "movies", rights, items),
        "Jellyfin Server",
    );
    let reader = HttpReader::new(Flavor::Jellyfin, &s.url, "tok");
    let r = run_source(&store, &reader, &opts(), None).unwrap();
    for (t, seen) in [("A", true), ("Saw", false), ("Uncut", false)] {
        assert_eq!(sees(&store, "kid", t), seen, "{t}");
    }
    assert!(said(&r, "kid").is_empty(), "{:?}", r.users.library_access);
}

/// The further version has a rating of its own. The film's tag counts for it all the same.
#[test]
fn a_version_with_its_own_rating_keeps_the_films_tag() {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let l = auto(&store, &host, "Filme", LibraryKind::Movies);
    there(
        &store,
        &l,
        ItemKind::Movie,
        &["A/A.mkv", "Saw/Saw.mkv", "Uncut/Uncut.mkv"],
    );
    read_through(&store);
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    for (n, name) in [(1, "A"), (2, "Saw"), (3, "Uncut")] {
        jf_film(
            &jf,
            n,
            900,
            name,
            &host.text(&format!("Filme/{name}/{name}.mkv")),
        );
        jf_set(&jf, n, "OfficialRating", "FSK 6");
        jf_set(&jf, n, "InheritedParentalRatingValue", 6);
    }
    jf_set(&jf, 2, "Tags", "horror");
    jf_set(&jf, 3, "OwnerId", guid(2));
    jf.user(2, "kid", None, false, None);
    let tag = "INSERT INTO Preferences(Kind, UserId, Value) VALUES (0, ?1, 'horror')";
    jf.c.execute(tag, [guid(2)]).unwrap();
    run(&store, &jf.path, &opts()).unwrap();
    for (t, seen) in [("A", true), ("Saw", false), ("Uncut", false)] {
        assert_eq!(sees(&store, "kid", t), seen, "{t}");
    }
}

/// Both films were put together there and lie elsewhere now, so only their titles match.
#[test]
fn a_version_known_by_its_title_keeps_the_films_tag() {
    let mut f = films(3);
    for n in [2, 3] {
        let i = f.src.items.iter_mut().find(|i| i.id == id(n)).unwrap();
        i.path = Some(format!("/anderswo/x{n}/x{n}.mkv"));
    }
    f.src.versions.insert(id(3), id(2));
    f.src.marks.insert(id(2), tagged(&["horror"]));
    f.src.marks.insert(id(3), tagged(&["laut"]));
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["horror".into()];
    f.src.users = vec![kid];
    f.import();
    assert!(f.sees("kid", "F1") && !f.sees("kid", "F2") && !f.sees("kid", "F3"));
}

// ---- Groups of films for accounts that were here ----

/// The account keeps its rights, so a group its owner did not see there opens: that is said.
#[test]
fn a_hidden_group_is_named_for_an_account_that_was_here() {
    let mut f = films(2);
    f.src.collections.push(SrcCollection {
        id: id(50),
        name: "Verboten".into(),
        members: vec![id(1)],
        mark: tagged(&["horror"]),
    });
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["horror".into()];
    f.src.users = vec![kid];
    let same = Policy {
        blocked_tags: vec!["horror".into()],
        ..Policy::default()
    };
    user_here(&f.store, "kid", same.clone());
    let r = f.import();
    assert_eq!(policy(&f.store, "kid"), same);
    // Its own tag may do it; whatever is open has to be named.
    let open = f.sees("kid", "Verboten");
    assert_eq!(limits(&r, "kid").contains(&"collections"), open);
    let mut f = films(2);
    f.src.collections.push(SrcCollection {
        id: id(50),
        name: "Verboten".into(),
        members: vec![id(1)],
        mark: SrcMark {
            rating: Some("Xx-Oho".into()),
            score: Some(18),
            ..SrcMark::default()
        },
    });
    f.src.users = vec![aged(1, "kid", 12)];
    let same = Policy {
        parental_rating: Some("FSK 12".into()),
        unrated_by_list: true,
        ..Policy::default()
    };
    user_here(&f.store, "kid", same);
    let r = f.import();
    assert!(f.sees("kid", "Verboten"));
    assert_eq!(limits(&r, "kid"), ["collections"]);
}

/// The group came over once. The next old server does not list its films, but it hides the group.
#[test]
fn a_group_whose_films_are_not_listed_is_named_too() {
    let mut f = films(2);
    let group = |members| SrcCollection {
        id: id(50),
        name: "Verboten".into(),
        members,
        mark: tagged(&["horror"]),
    };
    f.src.collections = vec![group(vec![id(1)])];
    f.import();
    f.src.collections = vec![group(vec![id(99)])];
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["horror".into()];
    let mut lea = kid.clone();
    (lea.id, lea.name) = (id(7100), "lea".into());
    f.src.users = vec![kid, lea];
    user_here(&f.store, "lea", Policy::default());
    assert!(f.sees("lea", "Verboten"));
    let r = f.import();
    assert!(!f.sees("kid", "Verboten"));
    assert!(limits(&r, "lea").contains(&"collections"));
}

// ---- Libraries inside others ----

/// The inner library was empty there and closed to the child. Too few films of the outer one are here
/// to say where its folder is, but a film in "Papa" would show up in it.
#[test]
fn an_empty_inner_library_closes_the_outer_one_also_without_proof() {
    let host = Host::new(&["Neu"]);
    let store = Store::new();
    let l = auto(&store, &host, "Neu", LibraryKind::Movies);
    there(&store, &l, ItemKind::Movie, &["F1/F1.mkv"]);
    read_through(&store);
    let mut src = source(vec![
        old(900, "Filme", LibraryKind::Movies, &["/old/filme"]),
        old(901, "Papa", LibraryKind::Movies, &["/old/filme/Papa"]),
    ]);
    for n in 1..=5 {
        let path = format!("/old/filme/F{n}/F{n}.mkv");
        src.items.push(film_of(n, 900, &path, &format!("F{n}")));
    }
    src.users = vec![limited("kid", &[900]), limited("lea", &[900, 901])];
    src.users[1].id = id(7100);
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    there(&store, &l, ItemKind::Movie, &["Papa/P1/P1.mkv"]);
    assert!(!sees(&store, "kid", "P1"));
    assert!(said(&r, "kid").contains(&"holds_more"));
    assert!(sees(&store, "lea", "F1"));
}

// ---- Between planning and writing ----

/// The metadata job rates the film while the import is at work. What the plan counted on is written.
#[test]
fn a_rating_that_changes_during_the_import_does_not_win() {
    let mut f = films(2);
    f.rate(1, "FSK 18", 18, None);
    f.src.users = vec![aged(1, "kid", 12)];
    refreshed(&f.store, "FSK 18");
    let meanwhile = || refreshed(&f.store, "FSK 0");
    engine_import::internals::run_meanwhile(&f.store, &Ready(f.src.clone()), &opts(), &meanwhile)
        .unwrap();
    assert!(!f.sees("kid", "F1"));
    refreshed(&f.store, "FSK 0");
    assert!(!f.sees("kid", "F1"));
}

// ---- Tags the way the old server compares them ----

/// Jellyfin compares tags without accents and, since 12, without punctuation.
#[test]
fn a_blocked_tag_also_hides_its_other_spellings() {
    let mut f = films(4);
    f.src.marks.insert(id(1), tagged(&["Für Große"]));
    f.src.marks.insert(id(2), tagged(&["Sci-Fi"]));
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["fur große".into(), "sci fi".into()];
    let mut early = kid.clone();
    (early.id, early.name) = (id(7100), "early".into());
    f.src.users = vec![kid, early];
    let same = Policy {
        blocked_tags: vec!["fur große".into(), "sci fi".into()],
        ..Policy::default()
    };
    user_here(&f.store, "early", same);
    let r = f.import();
    for t in ["F1", "F2"] {
        assert!(!f.sees("kid", t), "{t}");
    }
    assert!(f.sees("kid", "F3"));
    assert!(limits(&r, "early").contains(&"tags"), "{r:?}");
}

/// A tag on a library or on a folder counts for everything in it, and for what comes later: like a
/// folder hidden from somebody it closes the library around it.
#[test]
fn a_tag_on_a_folder_hides_what_is_in_it() {
    const PLAIN: &str = "MediaBrowser.Controller.Entities.Folder";
    let host = Host::new(&["Filme", "Papa"]);
    let store = Store::new();
    let films = auto(&store, &host, "Filme", LibraryKind::Movies);
    let papa = auto(&store, &host, "Papa", LibraryKind::Movies);
    there(&store, &films, ItemKind::Movie, &["A/A.mkv", "Alt/B/B.mkv"]);
    there(&store, &papa, ItemKind::Movie, &["C/C.mkv"]);
    read_through(&store);
    let dir = tempfile::tempdir().unwrap();
    let jf = jf_with_ratings(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    collection_folder(&jf, 901, "Papa", "movies", &[&host.text("Papa")]);
    jf_film(&jf, 1, 900, "A", &host.text("Filme/A/A.mkv"));
    jf_film(&jf, 2, 900, "B", &host.text("Filme/Alt/B/B.mkv"));
    jf_film(&jf, 3, 901, "C", &host.text("Papa/C/C.mkv"));
    jf.item(60, PLAIN, "Alt", None, Some(&host.text("Filme/Alt")), None);
    jf.top_parent(60, 900);
    jf_set(&jf, 60, "Tags", "alt");
    jf_set(&jf, 901, "Tags", "geheim");
    jf.user(1, "boss", None, true, None);
    jf.user(2, "kid", None, false, None);
    let tag = "INSERT INTO Preferences(Kind, UserId, Value) VALUES (0, ?1, 'alt|geheim')";
    jf.c.execute(tag, [guid(2)]).unwrap();
    // This one is only kept from "Papa".
    jf.user(3, "lea", None, false, None);
    let tag = "INSERT INTO Preferences(Kind, UserId, Value) VALUES (0, ?1, 'geheim')";
    jf.c.execute(tag, [guid(3)]).unwrap();
    let r = run(&store, &jf.path, &opts()).unwrap();
    assert!(sees(&store, "lea", "A") && sees(&store, "lea", "B") && !sees(&store, "lea", "C"));
    assert!(!sees(&store, "kid", "B") && !sees(&store, "kid", "C"));
    assert_eq!(said(&r, "kid"), ["holds_more"]);
    there(&store, &papa, ItemKind::Movie, &["D/D.mkv"]);
    there(&store, &films, ItemKind::Movie, &["Alt/E/E.mkv"]);
    for (who, title) in [("kid", "D"), ("lea", "D"), ("kid", "E")] {
        assert!(!sees(&store, who, title), "{who} {title}");
    }
    assert!(sees(&store, "boss", "C") && sees(&store, "boss", "D"));
}

// ---- Accounts the old server does not know ----

/// The import brings ratings and tags for its own people. Nobody else sees more by it.
#[test]
fn nobody_else_gets_a_title_by_the_marks_of_the_import() {
    let mut f = films(3);
    f.rate(1, "FSK 6", 6, None);
    f.src.marks.insert(id(2), tagged(&["kinder"]));
    let mut kid = aged(1, "kid", 12);
    kid.rights.allowed_tags = vec!["kinder".into()];
    f.src.users = vec![aged(2, "lea", 12), kid];
    refreshed(&f.store, "FSK 16");
    let young = Policy {
        parental_rating: Some("FSK 12".into()),
        ..Policy::default()
    };
    let only = Policy {
        allowed_tags: vec!["kinder".into()],
        ..Policy::default()
    };
    user_here(&f.store, "gast", young);
    user_here(&f.store, "tim", only);
    assert!(!f.sees("gast", "F1") && !f.sees("tim", "F2"));
    f.import();
    assert!(!f.sees("gast", "F1"));
    assert!(!f.sees("tim", "F2"));
}
