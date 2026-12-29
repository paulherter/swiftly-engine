//! Every file the old server hid is here and held, or named; and what one import held only in doubt
//! the next one gives back.

use engine_domain::{CueSlice, Provider};

use super::unsaid::{missing, tagged};
use super::*;

/// Accounts of one test: "kid" is blocked from "horror".
fn no_horror() -> SrcUser {
    let mut kid = aged(1, "kid", 0);
    kid.max_rating = None;
    kid.rights.blocked_tags = vec!["horror".into()];
    kid
}

fn id_of(store: &Store, title: &str) -> Id {
    let title = title.to_owned();
    let read = store.db().read_blocking(move |c| {
        let q = "SELECT id FROM item WHERE title = ?1";
        Ok(c.query_row(q, [title], |r| engine_db::sql::get_id(r, 0))
            .unwrap())
    });
    read.unwrap()
}

/// The metadata job found out what the title is.
fn identified(store: &Store, title: &str, number: &str) {
    let r = engine_domain::ProviderRef {
        item_id: id_of(store, title),
        provider: Provider::Tmdb,
        external_id: number.into(),
        confidence: Some(0.9),
        fetched_at: 1,
    };
    let set = move |tx: &mut engine_db::sync::Tx<'_>| engine_db::repo::misc::provider_set(tx, &r);
    store.db().write_blocking(set).unwrap();
}

/// The file is gone from the disk, and a scan has seen it.
fn deleted(store: &Store, title: &str) {
    let id = id_of(store, title);
    let gone = move |tx: &mut engine_db::sync::Tx<'_>| {
        engine_db::repo::item::delete_items(tx, &[id], true)
    };
    store.db().write_blocking(gone).unwrap();
}

/// Files differ in size; the other helpers make them all alike.
fn sized(store: &Store, title: &str, size: i64) {
    let id = id_of(store, title);
    let set = move |tx: &mut engine_db::sync::Tx<'_>| {
        let q = "UPDATE file SET size = ?2 WHERE item_id = ?1";
        let row = rusqlite::params![engine_db::sql::idb(&id), size];
        tx.conn().execute(q, row).unwrap();
        Ok(())
    };
    store.db().write_blocking(set).unwrap();
}

fn tags_of(store: &Store, title: &str) -> Vec<String> {
    let mut tags = ItemRepo::inherited_tags(store, id_of(store, title)).unwrap();
    tags.sort();
    tags
}

fn locked(store: &Store, title: &str) -> Vec<String> {
    let row = ItemRepo::by_id(store, id_of(store, title)).unwrap();
    row.unwrap().locked_fields
}

impl Films {
    /// "Papa" beside "Filme", there and here, with the films P1 to Pn.
    fn with_papa(&mut self, n: u32) -> Library {
        let root = self._host.text("Papa");
        std::fs::create_dir_all(self._host.at("Papa")).unwrap();
        let l = auto(&self.store, &self._host, "Papa", LibraryKind::Movies);
        for k in 1..=n {
            let name = format!("P{k}");
            let path = format!("{root}/{name}/{name}.mkv");
            self.src.items.push(film_of(20 + k, 901, &path, &name));
            let here = format!("{name}/{name}.mkv");
            there(&self.store, &l, ItemKind::Movie, &[&here]);
        }
        self.src
            .libraries
            .push(old(901, "Papa", LibraryKind::Movies, &[&root]));
        self.src.folders.insert(id(901), "Papa".into());
        read_through(&self.store);
        l
    }

    fn number(&mut self, n: u32, tmdb: &str) {
        let i = self.src.items.iter_mut().find(|i| i.id == id(n)).unwrap();
        i.providers = vec![(Provider::Tmdb, tmdb.into())];
    }
}

// ---- A: here and held, or named ----

/// Both libraries came over. One film of the closed one was moved into the open one and renamed on the
/// way: nobody can say which of the new ones it is, so none is shown.
#[test]
fn a_moved_and_renamed_film_of_a_closed_library_is_held_and_named() {
    let mut f = films(6);
    f.with_papa(5);
    deleted(&f.store, "P5");
    let new = ["Abend/Abend.mkv", "Neu/Neu.mkv"];
    there(&f.store, &f.lib, ItemKind::Movie, &new);
    f.src.users = vec![limited("kid", &[900]), limited("lea", &[900, 901])];
    f.src.users[1].id = id(7100);
    let r = f.import();
    assert!(!f.sees("kid", "Abend") && !f.sees("kid", "Neu"));
    assert!(f.sees("kid", "F1") && f.sees("lea", "Neu"));
    assert_eq!(missing(&r, "kid"), ["P5"]);
    assert!(said(&r, "lea").is_empty());
}

/// The same when it only comes after the import: the admin has read its name by then.
#[test]
fn a_film_that_is_missing_from_a_closed_library_is_named() {
    let mut f = films(3);
    f.with_papa(4);
    deleted(&f.store, "P2");
    f.src.users = vec![limited("kid", &[900])];
    let r = f.import();
    assert_eq!(missing(&r, "kid"), ["P2"]);
}

/// The film is here, its second file has another name now. That file is a title of its own here.
#[test]
fn a_second_file_with_another_name_is_held_and_named() {
    for api in [false, true] {
        for late in [false, true] {
            let mut f = films(3);
            f.src.items.retain(|i| i.id != id(3));
            f.src.items[1].name = "Saw".into();
            f.src.marks.insert(id(2), tagged(&["horror"]));
            let uncut = f._host.text("Filme/Saw Uncut/Saw Uncut.mkv");
            if api {
                let mut second = other(uncut, 900, ItemKind::Movie);
                second.of = Some(id(2));
                f.src.files.push(second);
            } else {
                f.src.items.push(film_of(9, 900, &uncut, "Saw Uncut"));
                f.src.versions.insert(id(9), id(2));
            }
            f.src.users = vec![no_horror()];
            if late {
                deleted(&f.store, "F3");
            }
            let r = f.import();
            assert!(f.sees("kid", "F1") && !f.sees("kid", "F2"));
            if !late {
                assert!(!f.sees("kid", "F3"), "{api}");
            }
            assert_eq!(missing(&r, "kid").len(), 1, "{api} {late}");
        }
    }
}

/// The second file of a hidden film was moved and renamed, and the film has a file here that the old
/// server did not know. That one is not the missing one, now or at the next import.
#[test]
fn a_new_file_of_a_film_is_not_its_missing_one() {
    for (kind, main_gone) in [
        (ItemKind::Extra, false),
        (ItemKind::Movie, false),
        (ItemKind::Movie, true),
    ] {
        let mut f = films(5);
        f.src.marks.insert(id(2), tagged(&["horror"]));
        f.number(2, "176");
        identified(&f.store, "F2", "176");
        let mut second = other(f._host.text("Filme/Uncut/Uncut.mkv"), 900, ItemKind::Movie);
        second.of = Some(id(2));
        f.src.files.push(second);
        if main_gone {
            // The other way round: the second file is here, and the first one is not.
            let i = f.src.items.iter_mut().find(|i| i.id == id(2)).unwrap();
            i.path = Some(f._host.text("Filme/Alt/Alt.mkv"));
            f.src.files[0].path = f._host.text("Filme/F2/F2.mkv");
        }
        let film = id_of(&f.store, "F2");
        let mut new = up(&f.lib, ItemKind::Extra, "Neues", None, "neues", None);
        new.parent = Some(engine_domain::ParentRef::Existing(film));
        new.files = vec![file(&f.lib, "F2", "F2 neu.mkv", 1)];
        ItemRepo::upsert_batch(&f.store, vec![new]).unwrap();
        sized(&f.store, "Neues", 7777);
        if kind == ItemKind::Movie {
            // Another version, not a trailer.
            let from = id_of(&f.store, "Neues");
            let join = move |tx: &mut engine_db::sync::Tx<'_>| {
                let (a, b) = (engine_db::sql::idb(&film), engine_db::sql::idb(&from));
                let q = "UPDATE file SET item_id = ?1 WHERE item_id = ?2";
                tx.conn().execute(q, [&a, &b]).unwrap();
                engine_db::repo::item::delete_items(tx, &[from], true)
            };
            f.store.db().write_blocking(join).unwrap();
        }
        there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
        f.src.users = vec![no_horror()];
        for n in 1..=2 {
            let r = f.import();
            assert!(!f.sees("kid", "Neu"), "{kind:?} {main_gone} {n}");
            assert_eq!(missing(&r, "kid").len(), 1, "{kind:?} {main_gone} {n}");
        }
    }
}

/// It was found by an earlier import, so its size is known. The new file of the film has another one.
#[test]
fn a_second_file_that_was_renamed_since_is_held_by_its_size() {
    let mut f = films(5);
    f.src.marks.insert(id(2), tagged(&["horror"]));
    let mut second = other(f._host.text("Filme/F3/F3.mkv"), 900, ItemKind::Movie);
    second.of = Some(id(2));
    f.src.files.push(second);
    f.src.items.retain(|i| i.id != id(3));
    for (n, title) in (1..).zip(["F1", "F2", "F3", "F4", "F5"]) {
        sized(&f.store, title, n * 1111);
    }
    f.src.users = vec![no_horror()];
    f.import();
    assert!(!f.sees("kid", "F3"));
    deleted(&f.store, "F3");
    let new = ["Neu/Neu.mkv", "Abend/Abend.mkv"];
    there(&f.store, &f.lib, ItemKind::Movie, &new);
    sized(&f.store, "Neu", 3333);
    let r = f.import();
    assert!(!f.sees("kid", "Neu") && f.sees("kid", "Abend"));
    assert_eq!(missing(&r, "kid").len(), 1);
}

/// A hidden album of one file with a cue sheet has another name after the first import: every track of
/// the file stays hidden, not only the first.
#[test]
fn every_track_of_a_renamed_cue_album_stays_hidden() {
    let host = Host::new(&["Musik"]);
    let store = Store::new();
    let l = auto(&store, &host, "Musik", LibraryKind::Music);
    let album = |name: &str, size: i64| {
        let parent = Some(engine_domain::ParentRef::InBatch(0));
        let mut batch = vec![up(&l, ItemKind::Album, name, None, name, None)];
        for k in 1..=3 {
            let title = format!("{name} {k}");
            let mut t = up(&l, ItemKind::Track, &title, None, &title, parent);
            if k == 1 {
                let mut one = file(&l, name, &format!("{name}.flac"), 1);
                one.kind = FileKind::Audio;
                t.files = vec![one];
            }
            batch.push(t);
        }
        let ids = ItemRepo::upsert_batch(&store, batch).unwrap();
        for (k, t) in (1..).zip(&ids[2..]) {
            let cut = CueSlice {
                anchor: ids[1],
                offset_ms: k * 1000,
                duration_ms: None,
            };
            ItemRepo::set_cue_track(&store, *t, Some(cut)).unwrap();
        }
        sized(&store, &format!("{name} 1"), size);
        ids
    };
    let root = host.text("Musik");
    let mut src = source(vec![old(900, "Musik", LibraryKind::Music, &[&root])]);
    let (loud, _) = (album("Laut", 4444), album("Leise", 5555));
    for (n, name) in (1..).zip(["Laut", "Leise"]) {
        let path = host.text(&format!("Musik/{name}/{name}.flac"));
        let mut one = other(path, 900, ItemKind::Track);
        one.id = Some(id(n));
        if name == "Laut" {
            one.mark = tagged(&["horror"]);
        }
        src.files.push(one);
    }
    src.users = vec![no_horror()];
    read_through(&store);
    run_source(&store, &Ready(src.clone()), &opts(), None).unwrap();
    assert!(!sees(&store, "kid", "Laut 3"));
    // What is in it goes first.
    let loud: Vec<Id> = loud.into_iter().rev().collect();
    let gone = move |tx: &mut engine_db::sync::Tx<'_>| {
        engine_db::repo::item::delete_items(tx, &loud, true)
    };
    store.db().write_blocking(gone).unwrap();
    album("Neu", 4444);
    album("Abend", 6666);
    for n in 1..=2 {
        let r = run_source(&store, &Ready(src.clone()), &opts(), None).unwrap();
        for t in ["Neu", "Neu 1", "Neu 2", "Neu 3"] {
            assert!(!sees(&store, "kid", t), "{t} {n}");
        }
        for t in ["Leise 2", "Abend", "Abend 1", "Abend 3"] {
            assert!(sees(&store, "kid", t), "{t} {n}");
        }
        assert_eq!(missing(&r, "kid").len(), 1, "{n}");
    }
}

/// One file with the whole album and a cue sheet: every track is that file.
#[test]
fn every_track_of_a_cue_album_goes_with_its_file() {
    let host = Host::new(&["Musik"]);
    let store = Store::new();
    let l = auto(&store, &host, "Musik", LibraryKind::Music);
    let mut src = source(vec![old(
        900,
        "Musik",
        LibraryKind::Music,
        &[&host.text("Musik")],
    )]);
    for (n, album) in (1..).zip(["Laut", "Leise"]) {
        let parent = Some(engine_domain::ParentRef::InBatch(0));
        let mut batch = vec![up(&l, ItemKind::Album, album, None, album, None)];
        for k in 1..=3 {
            let name = format!("{album} {k}");
            let mut t = up(&l, ItemKind::Track, &name, None, &name, parent);
            if k == 1 {
                let mut one = file(&l, album, &format!("{album}.flac"), 1);
                one.kind = FileKind::Audio;
                t.files = vec![one];
            }
            batch.push(t);
        }
        let ids = ItemRepo::upsert_batch(&store, batch).unwrap();
        for (k, t) in (1..).zip(&ids[2..]) {
            let cut = CueSlice {
                anchor: ids[1],
                offset_ms: k * 1000,
                duration_ms: None,
            };
            ItemRepo::set_cue_track(&store, *t, Some(cut)).unwrap();
        }
        let path = host.text(&format!("Musik/{album}/{album}.flac"));
        let mut one = other(path, 900, ItemKind::Track);
        one.id = Some(id(n));
        if album == "Laut" {
            one.mark = tagged(&["horror"]);
        }
        src.files.push(one);
    }
    read_through(&store);
    src.users = vec![no_horror()];
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    for t in ["Laut", "Laut 1", "Laut 2", "Laut 3"] {
        assert!(!sees(&store, "kid", t), "{t}");
    }
    for t in ["Leise", "Leise 1", "Leise 2", "Leise 3"] {
        assert!(sees(&store, "kid", t), "{t}");
    }
    assert!(said(&r, "kid").is_empty());
}

/// Two libraries had a file of the same name, and one file is here: the other one is missing.
#[test]
fn one_file_here_accounts_for_one_file_there() {
    let mut f = films(6);
    f.with_papa(4);
    let path = f._host.text("Papa/F1/F1.mkv");
    f.src.items.push(film_of(30, 901, &path, "F1 Uncut"));
    f.src.users = vec![limited("kid", &[900])];
    let r = f.import();
    assert!(f.sees("kid", "F1"));
    assert_eq!(missing(&r, "kid"), ["F1 Uncut"]);
}

// ---- B: no more than has to be ----

/// A film the child must not see was here and is deleted. That is no reason to hold back anything.
#[test]
fn a_hidden_title_that_was_deleted_since_is_not_missing() {
    let mut f = films(4);
    f.src.marks.insert(id(4), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    sized(&f.store, "F4", 4444);
    f.import();
    assert!(!f.sees("kid", "F4"));
    deleted(&f.store, "F4");
    there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
    for n in 1..=3 {
        let r = f.import();
        assert!(f.sees("kid", "Neu"), "{n}");
        assert_eq!(said(&r, "kid"), ["not_known"], "{n}");
        assert!(locked(&f.store, "Neu").is_empty(), "{n}");
    }
}

/// It was not deleted but copied to another name: the size gives it away.
#[test]
fn a_hidden_title_that_was_renamed_since_is_held() {
    let mut f = films(4);
    f.src.marks.insert(id(4), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    sized(&f.store, "F4", 4444);
    f.import();
    deleted(&f.store, "F4");
    let new = ["Neu/Neu.mkv", "Abend/Abend.mkv"];
    there(&f.store, &f.lib, ItemKind::Movie, &new);
    sized(&f.store, "Neu", 4444);
    let r = f.import();
    assert!(!f.sees("kid", "Neu"));
    assert!(f.sees("kid", "Abend"));
    assert_eq!(missing(&r, "kid"), ["F4"]);
}

/// The missing film has a number, and so has the new one: another one. That is another film.
#[test]
fn a_title_that_is_something_else_is_not_held() {
    let mut f = films(6);
    let lost = film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw");
    f.src.items.push(lost);
    f.number(9, "176");
    f.src.marks.insert(id(9), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    let new = ["Neu/Neu.mkv", "Raten/Raten.mkv"];
    there(&f.store, &f.lib, ItemKind::Movie, &new);
    identified(&f.store, "Neu", "177");
    let r = f.import();
    assert!(f.sees("kid", "Neu"));
    assert!(!f.sees("kid", "Raten"), "nobody knows what this one is");
    assert_eq!(missing(&r, "kid"), ["Saw"]);
}

/// Nobody can tell that a new file is the hidden film when it got the number of another one. The admin
/// gets the names of what the old server did not have and a limited person sees. That changes nothing.
#[test]
fn what_the_old_server_did_not_have_is_named_to_look_through() {
    let look = |r: &engine_import::Report, who: &str| {
        let mut all = r.users.library_access.iter();
        let note = all.find(|n| n.user == who && n.reason == "not_known");
        note.map(|n| (n.count, n.titles.clone()))
    };
    for hides in [true, false] {
        let mut f = films(5);
        f.src.items.push(film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw"));
        f.number(9, "176");
        if hides {
            f.src.marks.insert(id(9), tagged(&["horror"]));
        }
        let mut lea = aged(2, "lea", 0);
        lea.max_rating = None;
        f.src.users = vec![no_horror(), lea];
        there(
            &f.store,
            &f.lib,
            ItemKind::Movie,
            &["Neu/Neu.mkv", "Raten/Raten.mkv"],
        );
        identified(&f.store, "Neu", "177");
        for n in 1..=2 {
            let r = f.import();
            let want = hides.then(|| (1, vec!["Neu".to_owned()]));
            assert_eq!(look(&r, "kid"), want, "{hides} {n}: only what is shown");
            assert_eq!(look(&r, "lea"), None, "{hides} {n}: she has no limits");
            assert!(f.sees("kid", "Neu") && f.sees("lea", "Neu") && f.sees("lea", "Raten"));
            assert_eq!(f.sees("kid", "Raten"), !hides);
            assert!(tags_of(&f.store, "Neu").is_empty() && locked(&f.store, "Neu").is_empty());
        }
        assert!(f.import().is_noop());
    }
}

/// A second version put together by hand has no number of its own there: it is what its film is.
#[test]
fn a_missing_version_is_what_its_film_is() {
    let mut f = films(6);
    let uncut = film_of(9, 900, "/weg/F2 Uncut/F2 Uncut.mkv", "F2 Uncut");
    f.src.versions.insert(uncut.id, id(2));
    f.src.items.push(uncut);
    f.number(2, "176");
    f.src.marks.insert(id(2), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
    identified(&f.store, "Neu", "177");
    let r = f.import();
    assert!(f.sees("kid", "Neu") && !f.sees("kid", "F2"));
    assert_eq!(missing(&r, "kid"), ["F2 Uncut"]);
}

/// A series that was hidden itself, but not its only episode, counts beside a missing film.
#[test]
fn a_missing_series_counts_when_none_of_its_episodes_does() {
    let mut f = films(4);
    let mut show = film_of(8, 900, "", "Dark");
    (show.kind, show.path) = (SrcKind::Series, None);
    let mut one = film_of(80, 900, "/weg/Dark/Dark 1.mkv", "Dark 1");
    one.kind = SrcKind::Episode;
    (one.series_id, one.parent_id) = (Some(id(8)), Some(id(8)));
    let saw = film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw");
    f.src.items.extend([show, one, saw]);
    let rated = |age: i64| SrcMark {
        rating: Some(format!("FSK {age}")),
        score: Some(age),
        ..SrcMark::default()
    };
    f.src.marks.insert(id(8), rated(16));
    f.src.marks.insert(id(80), rated(6));
    f.src.marks.insert(id(9), rated(16));
    f.src.users = vec![aged(1, "kid", 12)];
    let r = f.import();
    let mut all = r.users.library_access.iter();
    let note = all.find(|n| n.reason == "hidden_missing").unwrap();
    assert_eq!(note.count, 2);
    assert_eq!(missing(&r, "kid"), ["Dark", "Saw"]);
}

/// What was held in doubt opens when the reason is gone: the film is found, or it is known what the
/// new one is. What the old server hid stays.
#[test]
fn an_import_takes_back_its_own_doubt() {
    for how in ["found", "identified", "allowed"] {
        let mut f = films(5);
        let path = f._host.text("Filme/Saw/Saw.mkv");
        f.src.items.push(film_of(9, 900, &path, "Saw"));
        f.number(9, "176");
        f.src.marks.insert(id(9), tagged(&["horror"]));
        f.src.marks.insert(id(5), tagged(&["horror"]));
        f.src.users = vec![no_horror()];
        there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
        f.import();
        assert!(!f.sees("kid", "Neu"), "{how}");
        assert!(f.import().is_noop(), "{how}: nothing changed");
        match how {
            "found" => there(&f.store, &f.lib, ItemKind::Movie, &["Saw/Saw.mkv"]),
            "identified" => identified(&f.store, "Neu", "177"),
            // The old server shows it now.
            _ => drop(f.src.marks.remove(&id(9))),
        }
        let r = f.import();
        assert!(f.sees("kid", "Neu"), "{how}");
        assert!(tags_of(&f.store, "Neu").is_empty(), "{how}");
        assert!(locked(&f.store, "Neu").is_empty(), "{how}");
        assert!(!f.sees("kid", "F5"), "{how}");
        if how == "found" {
            assert!(!f.sees("kid", "Saw"));
            assert_eq!(said(&r, "kid"), ["not_known"]);
        }
        assert!(f.import().is_noop(), "{how}: and nothing again");
    }
}

/// The old server does not list the reason any more. That proves nothing: what is held stays held, and
/// the admin hears it. It opens when the title turns out to be something else.
#[test]
fn a_doubt_stays_when_its_reason_is_only_not_listed_any_more() {
    let mut f = films(5);
    f.src.items.push(film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw"));
    f.number(9, "176");
    f.src.marks.insert(id(9), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
    f.import();
    let saw = f.src.items.pop().unwrap();
    there(&f.store, &f.lib, ItemKind::Movie, &["Abend/Abend.mkv"]);
    for n in 1..=2 {
        let r = f.import();
        assert!(!f.sees("kid", "Neu"), "{n}");
        assert!(f.sees("kid", "Abend"), "{n}: nothing new is held for it");
        assert_eq!(said(&r, "kid"), ["hidden_titles"], "{n}");
    }
    assert!(f.import().is_noop());
    identified(&f.store, "Neu", "177");
    let r = f.import();
    assert!(f.sees("kid", "Neu"));
    assert!(said(&r, "kid").is_empty());
    assert!(locked(&f.store, "Neu").is_empty());
    // Listed again, and here: that is an answer, too.
    f.src.items.push(saw);
    f.import();
    assert!(f.sees("kid", "Neu"));
}

/// The same for a title that was held because it lies beside a hidden one.
#[test]
fn a_doubt_stays_when_the_title_beside_it_is_not_listed_any_more() {
    let mut f = films(5);
    f.src.marks.insert(id(5), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    there(&f.store, &f.lib, ItemKind::Movie, &["F5/Zweite.mkv"]);
    f.import();
    assert!(!f.sees("kid", "Zweite"));
    f.src.items.retain(|i| i.id != id(5));
    let r = f.import();
    assert!(!f.sees("kid", "Zweite"));
    assert_eq!(said(&r, "kid"), ["hidden_titles"]);
}

/// The metadata job wrote tags of its own while the import was at work: no administrator did that, so
/// the doubt still ends.
#[test]
fn tags_that_came_during_the_import_do_not_keep_the_doubt() {
    let mut f = films(5);
    f.src.items.push(film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw"));
    f.number(9, "176");
    f.src.marks.insert(id(9), tagged(&["horror"]));
    f.src.users = vec![no_horror()];
    there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
    let new = id_of(&f.store, "Neu");
    let meanwhile = || {
        let patch = MetaPatch {
            tags: Some(vec!["heist".into()]),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&f.store, new, patch, 2).unwrap();
    };
    let src = Ready(f.src.clone());
    engine_import::internals::run_meanwhile(&f.store, &src, &opts(), &meanwhile).unwrap();
    assert!(!f.sees("kid", "Neu"));
    identified(&f.store, "Neu", "177");
    f.import();
    assert!(f.sees("kid", "Neu"));
    assert_eq!(tags_of(&f.store, "Neu"), ["heist"]);
    assert!(locked(&f.store, "Neu").is_empty());
}

/// An administrator has edited the tags since: from then on they are his.
#[test]
fn a_tag_an_administrator_has_looked_at_stays() {
    for keeps in [true, false] {
        let mut f = films(5);
        let lost = film_of(9, 900, "/weg/Saw/Saw.mkv", "Saw");
        f.src.items.push(lost);
        f.src.marks.insert(id(9), tagged(&["horror"]));
        f.src.users = vec![no_horror()];
        there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
        f.import();
        let neu = id_of(&f.store, "Neu");
        let edit = move |tx: &mut engine_db::sync::Tx<'_>| {
            let c = tx.conn();
            let add = "INSERT INTO item_value(item_id, kind, value) VALUES (?1, 'tag', 'abends')";
            c.execute(add, [engine_db::sql::idb(&neu)]).unwrap();
            if !keeps {
                let off = "DELETE FROM item_value WHERE item_id = ?1 AND value LIKE 'hidden for%'";
                c.execute(off, [engine_db::sql::idb(&neu)]).unwrap();
            }
            Ok(())
        };
        f.store.db().write_blocking(edit).unwrap();
        f.src.items.retain(|i| i.id != id(9));
        f.import();
        let want: &[&str] = if keeps {
            &["abends", "hidden for kid"]
        } else {
            &["abends"]
        };
        assert_eq!(tags_of(&f.store, "Neu"), want);
        assert!(!locked(&f.store, "Neu").is_empty());
    }
}

/// Somebody else's doubt, and a tag that is certain, are not taken back with it.
#[test]
fn only_the_doubt_that_is_gone_is_taken_back() {
    let mut f = films(5);
    for (n, tag) in [(8, "horror"), (9, "laut")] {
        let path = format!("/weg/W{n}/W{n}.mkv");
        f.src.items.push(film_of(n, 900, &path, &format!("W{n}")));
        f.src.marks.insert(id(n), tagged(&[tag]));
    }
    let mut lea = no_horror();
    (lea.id, lea.name) = (id(7100), "lea".into());
    lea.rights.blocked_tags = vec!["laut".into()];
    f.src.users = vec![no_horror(), lea];
    there(&f.store, &f.lib, ItemKind::Movie, &["Neu/Neu.mkv"]);
    f.import();
    assert!(!f.sees("kid", "Neu") && !f.sees("lea", "Neu"));
    f.src.marks.remove(&id(8));
    f.import();
    assert!(f.sees("kid", "Neu") && !f.sees("lea", "Neu"));
    refreshed(&f.store, "FSK 0");
    assert!(!f.sees("lea", "Neu"), "still locked for her");
    f.src.marks.remove(&id(9));
    f.import();
    assert!(f.sees("lea", "Neu"));
    assert!(locked(&f.store, "Neu").is_empty());
}

// ---- Whose account it is ----

/// An account of a version that did not write down where its rights are from. Another server brings
/// somebody of the same name; the old one still counts, also when it has a new id of its own.
#[test]
fn an_account_without_an_origin_still_follows_its_server() {
    let mut f = films(1);
    f.src.unique_ids = true;
    f.src.server_id = Some("one".into());
    f.src.users = vec![limited("kid", &[])];
    f.import();
    let kid = UserRepo::by_name(&f.store, "kid").unwrap().unwrap();
    let mut config = kid.config.clone();
    config.as_object_mut().unwrap().remove("import_from");
    let forget = move |tx: &mut engine_db::sync::Tx<'_>| {
        engine_db::repo::user::set_config(tx, kid.id, &config)
    };
    f.store.db().write_blocking(forget).unwrap();
    let mut two = f.src.clone();
    two.server_id = Some("two".into());
    two.users = vec![limited("kid", &[900])];
    two.users[0].id = id(7100);
    run_source(&f.store, &Ready(two), &opts(), None).unwrap();
    assert!(!f.sees("kid", "F1"), "the rights of the other server");
    f.src.server_id = Some("one, set up again".into());
    f.src.users = vec![limited("kid", &[900])];
    f.import();
    assert!(f.sees("kid", "F1"));
}

/// Plex counts its people from 1. When one of two servers does not say which it is, the same number
/// is no proof.
#[test]
fn the_same_number_on_a_server_nobody_knows_is_somebody_else() {
    let mut f = films(1);
    f.src.users = vec![limited("kid", &[])];
    f.import();
    f.src.server_id = Some("two".into());
    f.src.users = vec![limited("kid", &[900])];
    f.import();
    assert!(!f.sees("kid", "F1"));
}
