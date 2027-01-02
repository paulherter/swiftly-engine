//! Two artists of one name stay two, one artist with and without ids in the tags stays one (real
//! database, real scanner, stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::time::Instant;

use engine_db::{DbOptions, Store};
use engine_domain::artist_profile::profile_key;
use engine_domain::{
    Id, ImageOwner, ImageRepo, ImageRow, ItemKind, ItemRepo, LibraryKind, LibraryRepo, MetaPatch,
    MetaRepo, MusicTags, NewEntry, Playlist, PlaylistMedia, PlaylistRepo, Provider, ProviderRef,
    ProviderRefRepo, SettingRepo, UserItemData, UserItemDataRepo, UserRepo,
};

use crate::common::Tmp;
use crate::keep::World;

/// LISA of BLACKPINK and LiSA, as MusicBrainz knows them.
const LISA: &str = "9d5cbbd6-5c6b-4f1a-8f8b-1a1a1a1a1a1a";
const LISA_JP: &str = "a1b2c3d4-0000-4000-8000-2b2b2b2b2b2b";

fn world() -> World {
    World::new(LibraryKind::Music, 1)
}

/// A file with these tags: `folder/n.flac`, `n` is its name everywhere.
fn song(w: &World, folder: &str, n: &str, artist: &str, album: &str, id: Option<&str>) {
    w.probe.tags.lock().unwrap().insert(
        format!("{n}.flac"),
        MusicTags {
            title: Some(format!("Song {n}")),
            artist: Some(artist.into()),
            album_artist: Some(artist.into()),
            album: Some(album.into()),
            track: Some(1),
            mb_artist_id: id.map(str::to_owned),
            mb_album_artist_id: id.map(str::to_owned),
            ..MusicTags::default()
        },
    );
    w.roots[0].file(&format!("{folder}/{n}.flac"), n.as_bytes());
}

fn mbid(w: &World, item: Id) -> Option<String> {
    let refs = ProviderRefRepo::list(&w.store, item).unwrap();
    let mut refs = refs.into_iter();
    refs.find(|r| r.provider == Provider::MusicBrainzArtist)
        .map(|r| r.external_id)
}

/// Every artist as `title <id>` with the songs below.
fn artists(w: &World) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for a in w.live(ItemKind::Artist) {
        let name = format!("{} {}", a.title, mbid(w, a.id).as_deref().unwrap_or("-"));
        assert!(out.insert(name, Vec::new()).is_none(), "twice: {}", a.title);
    }
    for t in w.live(ItemKind::Track) {
        let up = |id: Option<Id>| ItemRepo::by_id(&w.store, id.unwrap()).unwrap().unwrap();
        let a = up(up(t.parent_id).parent_id);
        let name = format!("{} {}", a.title, mbid(w, a.id).as_deref().unwrap_or("-"));
        out.get_mut(&name).unwrap().push(t.title);
    }
    out.values_mut().for_each(|v| v.sort());
    out
}

fn is(w: &World, want: &[(&str, Option<&str>, &[&str])]) {
    let want: BTreeMap<String, Vec<String>> = want
        .iter()
        .map(|(name, id, songs)| {
            let songs = songs.iter().map(|s| format!("Song {s}")).collect();
            (format!("{name} {}", id.unwrap_or("-")), songs)
        })
        .collect();
    assert_eq!(artists(w), want);
}

#[test]
fn two_ids_under_one_name_are_two_artists() {
    let w = world();
    song(&w, "LISA/Alter Ego", "1", "LISA", "Alter Ego", Some(LISA));
    song(&w, "LiSA/LANDER", "2", "LiSA", "LANDER", Some(LISA_JP));
    // Both have an album of the same name.
    song(&w, "LISA/Best", "3", "LISA", "Best", Some(LISA));
    song(&w, "LiSA/Best (JP)", "4", "LiSA", "Best", Some(LISA_JP));
    let want: &[(&str, Option<&str>, &[&str])] = &[
        ("LISA", Some(LISA), &["1", "3"]),
        ("LiSA", Some(LISA_JP), &["2", "4"]),
    ];
    w.scan();
    is(&w, want);
    assert_eq!(w.live(ItemKind::Album).len(), 4);
    w.scan();
    is(&w, want);
}

/// Without any id two ways to write a name in two artist folders are two artists; they stay two.
#[test]
fn without_ids_two_ways_to_write_a_name_in_two_folders_are_two_artists() {
    for folders in [
        ["1/LISA/Alter Ego", "2/LiSA/LANDER"],
        ["LISA (Thailand)/Alter Ego", "LiSA/LANDER"],
        ["LISA/Alter Ego", "LiSA Japan/LANDER"],
        ["LISA - Alter Ego", "LiSA - LANDER"],
    ] {
        for at_once in [true, false] {
            let w = world();
            song(&w, folders[0], "1", "LISA", "Alter Ego", None);
            if !at_once {
                w.scan();
            }
            song(&w, folders[1], "2", "LiSA", "LANDER", None);
            let want: &[(&str, Option<&str>, &[&str])] =
                &[("LISA", None, &["1"]), ("LiSA", None, &["2"])];
            w.scan();
            is(&w, want);
            let before = w.live(ItemKind::Artist);
            LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
            w.scan();
            is(&w, want);
            let ids =
                |all: Vec<engine_domain::ItemRow>| all.iter().map(|a| a.id).collect::<Vec<_>>();
            assert_eq!(ids(w.live(ItemKind::Artist)), ids(before));
            // A song that lies loose goes to who is written like it.
            song(&w, "loose", "3", "LiSA", "Single", None);
            w.scan();
            is(&w, &[want[0], ("LiSA", None, &["2", "3"])]);
        }
    }
}

/// Where no folder tells, nobody guesses: one artist, until the lookup at night knows more.
#[test]
fn without_ids_and_artist_folders_one_name_is_one_artist_who_has_none() {
    let w = world();
    song(&w, "a", "1", "LISA", "Alter Ego", None);
    song(&w, "b", "2", "LiSA", "LANDER", None);
    w.scan();
    is(&w, &[("LISA", None, &["1", "2"])]);
}

/// Signs, marks and the case of a first letter are no other artist, in whatever folders.
#[test]
fn ways_to_write_a_name_that_nobody_means_are_one_artist() {
    for (one, other) in [
        ("Beyonce", "Beyonc\u{e9}"),
        ("AC-DC", "ACDC"),
        ("AC/DC", "ACDC"),
        ("the Beatles", "The Beatles"),
        ("Daft punk", "Daft Punk"),
        ("Bjo\u{308}rk", "Bjork"),
    ] {
        for (first, second) in [(one, other), (other, one)] {
            for at_once in [true, false] {
                for id in [None, Some(LISA)] {
                    let w = world();
                    let folder = |n: u32, a: &str| format!("{n}/{}/Album {n}", a.replace('/', "_"));
                    song(&w, &folder(1, first), "1", first, "Album 1", None);
                    if !at_once {
                        w.scan();
                    }
                    song(&w, &folder(2, second), "2", second, "Album 2", id);
                    w.scan();
                    w.scan();
                    let case = format!("{first}, {second}, at once: {at_once}, {id:?}");
                    let all = w.live(ItemKind::Artist);
                    assert_eq!(all.len(), 1, "{case}");
                    let logical = [first, second].map(|a| format!("artist:{}", a.to_lowercase()));
                    let gone = logical.iter().flat_map(|k| {
                        ItemRepo::find_by_logical_key(&w.store, w.lib.id, k).unwrap()
                    });
                    let gone = gone.filter(|i| i.id != all[0].id).count();
                    assert_eq!(gone, 0, "no empty entry stays: {case}");
                    assert_eq!(mbid(&w, all[0].id).as_deref(), id, "{case}");
                    assert_eq!(w.live(ItemKind::Album).len(), 2, "{case}");
                }
            }
        }
    }
}

/// Two who are kept apart turn out to be one: nothing is lost, and they stay one.
#[test]
fn two_ways_to_write_a_name_become_one_when_a_lookup_finds_one_id() {
    for turned in [false, true] {
        let w = world();
        song(&w, "1/ABBA/Arrival", "1", "ABBA", "Arrival", None);
        song(&w, "2/Abba/Waterloo", "2", "Abba", "Waterloo", None);
        w.scan();
        let mut both = w.live(ItemKind::Artist);
        assert_eq!(both.len(), 2);
        let user = w.user();
        for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
            for i in w.live(kind) {
                let mut d = UserItemData::new(user, i.content_key, 5);
                (d.is_favorite, d.rating, d.play_count) = (true, Some(8.0), 3);
                UserItemDataRepo::set(&w.store, d).unwrap();
            }
        }
        if turned {
            both.reverse();
        }
        looked_up(&w, both[0].id, LISA);
        w.scan();
        assert_eq!(w.live(ItemKind::Artist).len(), 2);
        looked_up(&w, both[1].id, LISA);
        w.scan();
        let one = w.only(ItemKind::Artist);
        assert_eq!(mbid(&w, one.id).as_deref(), Some(LISA));
        let all = [ItemKind::Artist, ItemKind::Album, ItemKind::Track].map(|k| w.live(k));
        for i in all.iter().flatten() {
            still_liked(&w, user, i.id, "merged");
        }
        LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
        w.scan();
        assert_eq!(w.only(ItemKind::Artist).id, one.id);
        for folder in ["1/ABBA/Ring", "2/Abba/Ring Ring"] {
            let n = &folder[..1];
            song(
                &w,
                folder,
                &format!("{n}{n}"),
                if n == "1" { "ABBA" } else { "Abba" },
                "Ring",
                None,
            );
        }
        w.scan();
        assert_eq!(w.only(ItemKind::Artist).id, one.id, "new albums");
    }
}

/// Nothing in the files tells them apart, the lookup at night does, album by album.
#[test]
fn albums_a_lookup_knows_the_artist_of_part_two_who_were_one() {
    let w = world();
    song(&w, "a", "1", "LISA", "Alter Ego", None);
    song(&w, "b", "2", "LiSA", "LANDER", None);
    song(&w, "c", "3", "Lisa", "Demo", None);
    w.scan();
    let both = w.only(ItemKind::Artist);
    let album = |t: &str| {
        let all = w.live(ItemKind::Album);
        all.iter().find(|a| a.title == t).unwrap().id
    };
    let by = vec![
        (album("Alter Ego"), LISA.to_owned()),
        (album("LANDER"), LISA_JP.to_owned()),
    ];
    ItemRepo::albums_are_by(&w.store, by).unwrap();
    w.scan();
    let want: &[(&str, Option<&str>, &[&str])] = &[
        ("LISA", Some(LISA), &["1"]),
        ("LiSA", Some(LISA_JP), &["2"]),
        ("Lisa", None, &["3"]),
    ];
    is(&w, want);
    let now = ItemRepo::by_id(&w.store, both.id).unwrap().unwrap();
    assert_eq!(
        now.title, both.title,
        "the entry stays with who it was called after"
    );
    w.scan();
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
    w.scan();
    is(&w, want);
}

/// A library that has the two as one: the next scan parts them and loses nothing. What a lookup
/// found for the two together is asked anew.
#[test]
fn two_who_were_one_without_ids_are_parted_by_the_next_scan() {
    let w = world();
    song(&w, "1/a/Alter Ego", "1", "LISA", "Alter Ego", None);
    song(&w, "2/b/LANDER", "2", "LiSA", "LANDER", None);
    w.scan();
    let both = w.only(ItemKind::Artist);
    looked_up(&w, both.id, LISA_JP);
    let user = w.user();
    for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
        for i in w.live(kind) {
            let mut d = UserItemData::new(user, i.content_key, 5);
            (d.is_favorite, d.rating, d.play_count) = (true, Some(8.0), 3);
            UserItemDataRepo::set(&w.store, d).unwrap();
        }
    }
    // As if the folders had been called so when an older version read them.
    let root = w.roots[0].0.clone();
    for (old, new) in [("1/a", "1/LISA"), ("2/b", "2/LiSA")] {
        std::fs::rename(root.join(old), root.join(new)).unwrap();
        let (old, new) = (root.join(old), root.join(new));
        let (old, new) = (old.display().to_string(), new.display().to_string());
        let write = w.store.db().write_blocking(move |tx| {
            let sql = "UPDATE dir SET path = replace(path, ?1, ?2)";
            tx.conn().execute(sql, [old, new]).unwrap();
            Ok(())
        });
        write.unwrap();
    }
    let songs: Vec<Id> = w.live(ItemKind::Track).iter().map(|t| t.id).collect();
    let opened = w.probe.count();
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
    w.scan();
    is(&w, &[("LISA", None, &["1"]), ("LiSA", None, &["2"])]);
    assert_eq!(w.probe.count(), opened, "no file was opened for it");
    let now: Vec<Id> = w.live(ItemKind::Track).iter().map(|t| t.id).collect();
    assert_eq!(now, songs);
    for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
        for i in w.live(kind) {
            still_liked(&w, user, i.id, "parted");
        }
    }
}

#[test]
fn files_without_ids_join_the_artist_written_like_them() {
    let w = world();
    song(&w, "a", "1", "LISA", "Alter Ego", Some(LISA));
    song(&w, "b", "2", "LiSA", "LANDER", Some(LISA_JP));
    song(&w, "c", "3", "LISA", "Lalisa", None);
    song(&w, "d", "4", "LiSA", "Catch the Moment", None);
    // Nobody can say who this is.
    song(&w, "e", "5", "Lisa", "Demo", None);
    w.scan();
    is(
        &w,
        &[
            ("LISA", Some(LISA), &["1", "3"]),
            ("LiSA", Some(LISA_JP), &["2", "4"]),
            ("Lisa", None, &["5"]),
        ],
    );
}

/// The files without ids come first, and the ones that tell them apart come a scan later.
#[test]
fn files_without_ids_are_parted_when_the_second_artist_arrives() {
    let w = world();
    song(&w, "a", "1", "LISA", "Lalisa", None);
    song(&w, "b", "2", "LiSA", "Catch", None);
    w.scan();
    let both = w.only(ItemKind::Artist);
    song(&w, "LISA/Alter Ego", "3", "LISA", "Alter Ego", Some(LISA));
    w.scan();
    song(&w, "LiSA/LANDER", "4", "LiSA", "LANDER", Some(LISA_JP));
    w.scan();
    is(
        &w,
        &[
            ("LISA", Some(LISA), &["1", "3"]),
            ("LiSA", Some(LISA_JP), &["2", "4"]),
        ],
    );
    let lisa = w.live(ItemKind::Artist);
    let lisa = lisa.iter().find(|a| a.title == "LISA").unwrap();
    assert_eq!(lisa.id, both.id, "the first keeps the entry");
}

/// What people liked hangs on the entry: it stays with the one it was called after, whichever
/// folder comes first and whoever gets an id first.
#[test]
fn the_entry_stays_with_who_it_was_called_after_in_every_order() {
    let (lisa, jp) = (("LISA", LISA), ("LiSA", LISA_JP));
    for (first, second) in [(lisa, jp), (jp, lisa)] {
        for ids in [vec![first, second], vec![second, first]] {
            for at_once in [false, true] {
                // The folders say nothing but the order.
                let w = world();
                song(&w, "1", "1", first.0, "One", None);
                song(&w, "2", "2", second.0, "Two", None);
                w.scan();
                let entry = w.only(ItemKind::Artist);
                assert_eq!(entry.title, first.0);
                for (n, (name, id)) in ids.iter().enumerate() {
                    let n = (n + 3).to_string();
                    song(&w, &n, &n, name, &format!("Album {n}"), Some(id));
                    if !at_once {
                        w.scan();
                    }
                }
                w.scan();
                let all = w.live(ItemKind::Artist);
                assert_eq!(all.len(), 2);
                let now = all.iter().find(|a| a.id == entry.id);
                let now = now.expect("the entry is there");
                let case = format!("{first:?} first, ids {ids:?}, at once: {at_once}");
                assert_eq!(now.title, first.0, "{case}");
                assert_eq!(mbid(&w, now.id).as_deref(), Some(first.1), "{case}");
            }
        }
    }
}

/// The entry of LiSA without an id, liked, rated and played with its album and song, and the same
/// for who it is once that is known.
fn liked_without_an_id(w: &World, unknown: &str) -> (Id, Vec<Id>) {
    song(w, "5", "1", "LISA", "One", Some(LISA));
    song(w, unknown, "2", "LiSA", "Two", None);
    w.scan();
    let all = w.live(ItemKind::Artist).into_iter();
    let entry = all.into_iter().find(|a| a.title == "LiSA").unwrap();
    assert_eq!(mbid(w, entry.id), None);
    let user = w.user();
    let mut ids = Vec::new();
    for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
        let titles = ["LiSA", "Two", "Song 2"];
        let all = w.live(kind).into_iter();
        for i in all.filter(|i| titles.contains(&&*i.title)) {
            let mut d = UserItemData::new(user, i.content_key, 5);
            (d.is_favorite, d.rating, d.play_count) = (true, Some(8.0), 3);
            UserItemDataRepo::set(&w.store, d).unwrap();
            ids.push(i.id);
        }
    }
    assert_eq!(ids.len(), 3);
    (user, ids)
}

fn still_liked(w: &World, user: Id, item: Id, case: &str) {
    let i = ItemRepo::by_id(&w.store, item).unwrap().unwrap();
    assert!(i.missing_since.is_none(), "{case}: {} is gone", i.title);
    let d = UserItemDataRepo::get(&w.store, user, &i.content_key).unwrap();
    let d = d.map(|d| (d.is_favorite, d.rating, d.play_count));
    assert_eq!(d, Some((true, Some(8.0), 3)), "{case}: {}", i.title);
}

/// The id of an entry without one comes with a later file: the entry takes it on and keeps what
/// people did with it.
#[test]
fn an_entry_without_an_id_that_gets_one_later_keeps_what_people_did() {
    for (unknown, known) in [("3", "7"), ("7", "3"), ("1", "2"), ("2", "1")] {
        let case = format!("unknown in {unknown}, known in {known}");
        let w = world();
        let (user, ids) = liked_without_an_id(&w, unknown);
        song(&w, known, "4", "LiSA", "Four", Some(LISA_JP));
        w.scan();
        is(
            &w,
            &[
                ("LISA", Some(LISA), &["1"]),
                ("LiSA", Some(LISA_JP), &["2", "4"]),
            ],
        );
        assert_eq!(mbid(&w, ids[0]).as_deref(), Some(LISA_JP), "{case}");
        for id in ids {
            still_liked(&w, user, id, &case);
        }
    }
}

/// A lookup finds that the entry is one the library has: what people did with it goes there.
#[test]
fn an_entry_that_joins_another_brings_what_people_did_along() {
    let w = world();
    let (user, ids) = liked_without_an_id(&w, "7");
    looked_up(&w, ids[0], LISA);
    w.scan();
    let one = w.only(ItemKind::Artist);
    for id in [one.id, ids[1], ids[2]] {
        still_liked(&w, user, id, "joined");
    }
}

/// One artist, some files with ids and some without, in every order the folders can come.
#[test]
fn one_artist_with_and_without_ids_does_not_split() {
    for tagged in 0..3 {
        let w = world();
        for (n, album) in ["One", "Two", "Three"].into_iter().enumerate() {
            let id = (n == tagged).then_some(LISA);
            let name = if n == 1 { "Lisa" } else { "LISA" };
            let folder = format!("LISA/{n} {album}");
            song(&w, &folder, &n.to_string(), name, album, id);
        }
        w.scan();
        let all = w.live(ItemKind::Artist);
        assert_eq!(all.len(), 1, "{tagged}");
        assert_eq!(mbid(&w, all[0].id).as_deref(), Some(LISA));
    }
}

/// Two bands written the same: the folders tell them apart where the tags do not.
#[test]
fn bands_of_the_same_name_in_other_genres_stay_apart() {
    let (us, uk) = (LISA, LISA_JP);
    let w = world();
    song(
        &w,
        "Nirvana/Nevermind",
        "1",
        "Nirvana",
        "Nevermind",
        Some(us),
    );
    song(&w, "Nirvana/Bleach", "2", "Nirvana", "Bleach", None);
    song(
        &w,
        "Nirvana (UK)/Rainbow",
        "3",
        "Nirvana",
        "Rainbow",
        Some(uk),
    );
    song(
        &w,
        "Nirvana (UK)/Dedicated",
        "4",
        "Nirvana",
        "Dedicated",
        None,
    );
    song(&w, "Loose", "5", "Nirvana", "Hits", None);
    w.scan();
    is(
        &w,
        &[
            ("Nirvana", Some(us), &["1", "2"]),
            ("Nirvana", Some(uk), &["3", "4"]),
            // In no folder of either: nobody guesses.
            ("Nirvana", None, &["5"]),
        ],
    );
}

#[test]
fn tags_beat_the_folder_when_they_disagree() {
    let w = world();
    song(&w, "LISA/Alter Ego", "1", "LISA", "Alter Ego", Some(LISA));
    // LiSA's album in LISA's folder.
    song(&w, "LISA/LANDER", "2", "LiSA", "LANDER", Some(LISA_JP));
    song(&w, "LISA/Other", "3", "Someone Else", "Other", None);
    w.scan();
    is(
        &w,
        &[
            ("LISA", Some(LISA), &["1"]),
            ("LiSA", Some(LISA_JP), &["2"]),
            ("Someone Else", None, &["3"]),
        ],
    );
}

#[test]
fn a_scan_that_finds_nothing_new_changes_nothing() {
    let w = world();
    song(&w, "a", "1", "LISA", "Alter Ego", Some(LISA));
    song(&w, "b", "2", "LiSA", "LANDER", Some(LISA_JP));
    song(&w, "c", "3", "Lisa", "Demo", None);
    w.scan();
    let all = || {
        let kinds = [ItemKind::Artist, ItemKind::Album, ItemKind::Track];
        kinds.map(|k| w.live(k))
    };
    let before = all();
    w.scan();
    assert_eq!(all(), before);
    // Read again folder by folder, as after an update of the engine.
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
    w.scan();
    let keys = |v: [Vec<engine_domain::ItemRow>; 3]| {
        let all = v.into_iter().flatten();
        all.map(|i| (i.id, i.parent_id, i.title, i.content_key))
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(all()), keys(before));
}

/// The id somebody set by hand stays, and the files without ids with it.
#[test]
fn an_id_set_by_hand_stays() {
    let w = world();
    song(&w, "a", "1", "LISA", "Alter Ego", None);
    w.scan();
    let a = w.only(ItemKind::Artist);
    let by_hand = ProviderRef {
        item_id: a.id,
        provider: Provider::MusicBrainzArtist,
        external_id: LISA.into(),
        confidence: Some(1.0),
        fetched_at: 1,
    };
    ProviderRefRepo::set(&w.store, by_hand).unwrap();
    song(&w, "b", "2", "LiSA", "LANDER", Some(LISA_JP));
    w.scan();
    is(
        &w,
        &[
            ("LISA", Some(LISA), &["1"]),
            ("LiSA", Some(LISA_JP), &["2"]),
        ],
    );
}

fn looked_up(w: &World, item: Id, id: &str) {
    let found = ProviderRef {
        item_id: item,
        provider: Provider::MusicBrainzArtist,
        external_id: id.into(),
        confidence: Some(0.85),
        fetched_at: 1,
    };
    assert!(ProviderRefRepo::set_if_unsure(&w.store, found).unwrap());
}

/// A lookup finds that "Lisa" without an id is the LISA the library has: they become one.
#[test]
fn an_artist_the_lookup_knows_joins_the_one_with_that_id() {
    let w = world();
    song(&w, "a", "1", "LISA", "Alter Ego", Some(LISA));
    song(&w, "b", "2", "LiSA", "LANDER", Some(LISA_JP));
    song(&w, "c", "3", "Lisa", "Lalisa", None);
    w.scan();
    let all = w.live(ItemKind::Artist);
    let nobody = all.iter().find(|a| a.title == "Lisa").unwrap();
    looked_up(&w, nobody.id, LISA);
    w.scan();
    let joined: &[(&str, Option<&str>, &[&str])] = &[
        ("LISA", Some(LISA), &["1", "3"]),
        ("LiSA", Some(LISA_JP), &["2"]),
    ];
    is(&w, joined);
    // And stay one when the folders are read again.
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
    w.scan();
    is(&w, joined);
    // Another unknown one is not the one that was looked up.
    song(&w, "d", "4", "Lisa", "Demo", None);
    w.scan();
    is(&w, &[joined[0], joined[1], ("Lisa", None, &["4"])]);
}

/// What was fetched for the wrong artist goes with the wrong id. What somebody chose stays.
#[test]
fn another_id_takes_the_picture_and_the_text_of_the_old_one_away() {
    let w = world();
    song(&w, "a", "1", "LISA", "Lalisa", None);
    w.scan();
    let a = w.only(ItemKind::Artist);
    looked_up(&w, a.id, LISA_JP);
    let picture = |kind: &str, source: &str| {
        let row = ImageRow {
            id: Id::from_bytes([kind.len() as u8; 16]),
            owner: ImageOwner::Item,
            owner_id: a.id,
            kind: kind.into(),
            idx: 0,
            tag: source.into(),
            path: "x".into(),
            source: source.into(),
            width: None,
            height: None,
            blurhash: None,
            dominant_rgb: None,
            fetched_at: 1,
        };
        ImageRepo::set(&w.store, row).unwrap();
    };
    picture("primary", "wikimedia");
    picture("backdrop", "upload");
    let text = "A Japanese singer.";
    let patch = MetaPatch {
        overview: Some(text.into()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&w.store, a.id, patch, 1).unwrap();
    let state = serde_json::json!({
        "picture_done": true, "overview_done": true,
        "picture": {"tag": "wikimedia", "license": "l", "source_url": "u"},
        "overview": {"name": "Wikipedia", "url": "u", "license": "l", "text": text},
    });
    SettingRepo::set(&w.store, &profile_key(a.id), state, 1).unwrap();

    song(&w, "b", "2", "LISA", "Alter Ego", Some(LISA));
    w.scan();
    let a = w.only(ItemKind::Artist);
    assert_eq!(mbid(&w, a.id).as_deref(), Some(LISA));
    assert_eq!(a.overview, None);
    let left = ImageRepo::list(&w.store, ImageOwner::Item, a.id).unwrap();
    assert_eq!(
        left.iter().map(|i| &*i.source).collect::<Vec<_>>(),
        ["upload"]
    );
    let state = SettingRepo::get(&w.store, &profile_key(a.id)).unwrap();
    assert!(state.is_none(), "looked at anew");
}

/// A library as 0.1.0-beta.6 left it (migration 0061): both artists in one entry, and a third one
/// with the wrong id from a lookup by name. `cargo nextest run -p engine-scan --run-ignored only
/// makes_the_library_of_beta_6` on a checkout of that version writes it; `/ROOT` is the root.
const BETA_6: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/beta-6-music.db"
);

/// Folder, song, artist, album, id.
const OLD_SONGS: [(&str, &str, &str, &str, Option<&str>); 7] = [
    ("A/Alter Ego", "1", "LISA", "Alter Ego", Some(LISA)),
    ("A/Best", "2", "LISA", "Best", Some(LISA)),
    ("A/Lalisa", "3", "LISA", "Lalisa", None),
    ("B/Best", "4", "LiSA", "Best", Some(LISA_JP)),
    ("B/LANDER", "5", "LiSA", "LANDER", Some(LISA_JP)),
    ("B/Catch", "6", "LiSA", "Catch", None),
    ("C/Solo", "7", "Solo", "Alone", None),
];

fn set_time(file: &std::path::Path) {
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let f = std::fs::File::options().write(true).open(file).unwrap();
    f.set_modified(at).unwrap();
}

#[test]
#[ignore = "writes the fixture, on a checkout of the old version"]
fn makes_the_library_of_beta_6() {
    let w = world();
    for (folder, n, artist, album, id) in OLD_SONGS {
        song(&w, folder, n, artist, album, id);
        set_time(&w.roots[0].0.join(format!("{folder}/{n}.flac")));
    }
    w.scan();
    let user = w.user();
    let mut entries = Vec::new();
    for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
        for i in w.live(kind) {
            let mut d = UserItemData::new(user, i.content_key.clone(), 5);
            d.is_favorite = true;
            if kind == ItemKind::Track {
                d.play_count = 3;
                d.played = true;
                d.rating = Some(8.0);
                entries.push(NewEntry {
                    item: i.id,
                    content_key: i.content_key,
                });
            }
            UserItemDataRepo::set(&w.store, d).unwrap();
        }
    }
    let list = Playlist {
        id: Id::from_bytes([7; 16]),
        owner: user,
        name: "Mine".into(),
        media: PlaylistMedia::Audio,
        created_at: 1,
        updated_at: 1,
        entry_count: 0,
        rule: None,
    };
    PlaylistRepo::create_playlist(&w.store, list, entries).unwrap();
    let solo = w.live(ItemKind::Artist);
    let solo = solo.iter().find(|a| a.title == "Solo").unwrap();
    let wrong = ProviderRef {
        item_id: solo.id,
        provider: Provider::MusicBrainzArtist,
        external_id: "wrong-from-a-lookup".into(),
        confidence: Some(0.8),
        fetched_at: 1,
    };
    ProviderRefRepo::set(&w.store, wrong).unwrap();
    SettingRepo::set(
        &w.store,
        "mb.artist.0011",
        serde_json::json!({"id": "x"}),
        1,
    )
    .unwrap();
    let root = w.roots[0].0.to_string_lossy().into_owned();
    let to_root = format!("UPDATE dir SET path = replace(path, '{root}', '/ROOT')");
    let roots = format!("UPDATE library SET roots = replace(roots, '{root}', '/ROOT')");
    w.store
        .db()
        .write_blocking(move |tx| {
            tx.conn().execute(&to_root, []).unwrap();
            tx.conn().execute(&roots, []).unwrap();
            Ok(())
        })
        .unwrap();
    let file = w.store.db();
    let file = file.read_blocking(|c| Ok(c.path().unwrap().to_owned()));
    let file = file.unwrap();
    engine_db::backup_file(file.as_ref(), BETA_6.as_ref()).unwrap();
}

/// Point 4: the next normal scan parts who was one by mistake, and what people did stays with the
/// songs.
#[test]
fn a_library_of_the_version_before_is_repaired_by_one_scan() {
    let root = Tmp::new("beta6");
    for (folder, n, ..) in OLD_SONGS {
        root.file(&format!("{folder}/{n}.flac"), n.as_bytes());
        set_time(&root.0.join(format!("{folder}/{n}.flac")));
    }
    let db = Tmp::new("beta6-db");
    let file = db.0.join("engine.db");
    std::fs::copy(BETA_6, &file).unwrap();
    let store = Store::open(&file, DbOptions::default()).unwrap();
    assert!(
        SettingRepo::get(&store, "mb.artist.0011")
            .unwrap()
            .is_none(),
        "the answers of the old lookup are gone"
    );
    let at = root.0.to_string_lossy().into_owned();
    let dirs = format!("UPDATE dir SET path = replace(path, '/ROOT', '{at}')");
    let roots = format!("UPDATE library SET roots = replace(roots, '/ROOT', '{at}')");
    store
        .db()
        .write_blocking(move |tx| {
            tx.conn().execute(&dirs, []).unwrap();
            tx.conn().execute(&roots, []).unwrap();
            Ok(())
        })
        .unwrap();
    let w = World::of(store, root);
    let songs = |w: &World| -> BTreeMap<String, Id> {
        let all = w.live(ItemKind::Track).into_iter();
        all.map(|t| (t.title, t.id)).collect()
    };
    let (before, merged) = (songs(&w), w.live(ItemKind::Artist));
    assert_eq!((before.len(), merged.len()), (7, 2), "both in one");

    w.scan();
    is(
        &w,
        &[
            ("LISA", Some(LISA), &["1", "2", "3"]),
            ("LiSA", Some(LISA_JP), &["4", "5", "6"]),
            ("Solo", Some("wrong-from-a-lookup"), &["7"]),
        ],
    );
    assert_eq!(w.probe.count(), 0, "no file was opened for it");
    assert_eq!(songs(&w), before, "the songs keep their ids");
    let user = UserRepo::list(&w.store).unwrap().remove(0).id;
    let data = |key: &str| UserItemDataRepo::get(&w.store, user, key).unwrap();
    for t in w.live(ItemKind::Track) {
        let d = data(&t.content_key).unwrap_or_else(|| panic!("{} lost its data", t.title));
        assert_eq!(
            (d.play_count, d.is_favorite, d.rating),
            (3, true, Some(8.0))
        );
    }
    let loved = |kind| -> Vec<String> {
        let all = w.live(kind).into_iter();
        let all = all.filter(|i| data(&i.content_key).is_some_and(|d| d.is_favorite));
        let mut all: Vec<String> = all.map(|i| i.title).collect();
        all.sort();
        all
    };
    // Songs of both were liked: nobody can say who was meant by the heart of the two in one, nor
    // which of the two albums in one "Best". Both have it.
    assert_eq!(loved(ItemKind::Artist), ["LISA", "LiSA", "Solo"]);
    assert_eq!(
        loved(ItemKind::Album),
        [
            "Alone",
            "Alter Ego",
            "Best",
            "Best",
            "Catch",
            "LANDER",
            "Lalisa"
        ]
    );
    let list = PlaylistRepo::playlists_of(&w.store, user)
        .unwrap()
        .remove(0);
    let entries = PlaylistRepo::entries(&w.store, list.id).unwrap();
    let mut listed: Vec<Id> = entries.iter().filter_map(|e| e.item).collect();
    let mut all: Vec<Id> = before.values().copied().collect();
    listed.sort();
    all.sort();
    assert_eq!(listed, all);

    let items = || [ItemKind::Artist, ItemKind::Album, ItemKind::Track].map(|k| w.live(k));
    let after = items();
    w.scan();
    assert_eq!(items(), after, "once is enough");
}

/// `cargo nextest run -p engine-scan --release --run-ignored only fifty_thousand --no-capture`
#[test]
#[ignore = "a measurement"]
fn fifty_thousand_songs_are_read_as_fast_as_before() {
    let w = World::new(LibraryKind::Music, 1);
    for n in 0..50_000u32 {
        let (artist, album) = (n / 20, n / 10);
        let id = (artist % 3 != 0).then(|| format!("{artist:08}-2222-3333-4444-555555555555"));
        w.probe.tags.lock().unwrap().insert(
            format!("{n}.flac"),
            MusicTags {
                title: Some(format!("Song {n}")),
                artist: Some(format!("Artist {artist}")),
                album_artist: Some(format!("Artist {artist}")),
                album: Some(format!("Album {album}")),
                track: Some(n % 10 + 1),
                mb_artist_id: id.clone(),
                mb_album_artist_id: id,
                ..MusicTags::default()
            },
        );
        let at = format!("Artist {artist}/Album {album}/{n}.flac");
        w.roots[0].file(&at, n.to_string().as_bytes());
    }
    let timed = |what: &str| {
        let at = Instant::now();
        w.scan();
        println!("{what}: {} ms", at.elapsed().as_millis());
    };
    timed("first scan");
    timed("nothing changed");
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
    timed("every folder read again");
    timed("nothing changed");
}
