//! "Similar artists" and "appears on" of an artist on the real store: genres stand on the songs only (as a scan writes them),
//! guests only in the tags of the files.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use engine_core::{Core, CoreConfig, ItemView, Repos, Session};
use engine_db::{DbOptions, Store};
use engine_domain::*;

fn node(library: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
    let key = format!("{library}:{}:{title}", kind.as_str());
    ItemUpsert {
        library,
        kind,
        parent,
        existing: None,
        logical_key: key.clone(),
        content_key: key,
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn song(dir: &DirRef, title: &str, album: ParentRef, artist: &str) -> ItemUpsert {
    let mut n = node(dir.library, ItemKind::Track, title, Some(album));
    n.files = vec![FileUpsert {
        dir: dir.clone(),
        name: format!("{title}.mp3"),
        size: 1,
        mtime_ns: 1,
        created_ms: None,
        inode: None,
        kind: FileKind::Audio,
        part_no: None,
        version_label: None,
        probe_tier: 1,
        media: Some(Tier1Info {
            container: "mp3".into(),
            duration_ms: Some(1000),
            bitrate: None,
            streams: vec![],
            tags: Some(MusicTags {
                artist: Some(artist.into()),
                ..MusicTags::default()
            }),
        }),
        existing_file: None,
    }];
    n
}

pub(crate) struct Lib {
    pub(crate) store: Store,
    pub(crate) core: Core,
    pub(crate) _tmp: tempfile::TempDir,
}

impl Lib {
    pub(crate) fn new() -> Lib {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        store.nothing_unread();
        let core = Core::new(
            Repos::from_one(store.clone()),
            CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        )
        .with_music_affinity(Arc::new(store.clone()))
        .with_music_sound(Arc::new(store.clone()));
        Lib {
            store,
            core,
            _tmp: tmp,
        }
    }

    pub(crate) fn library(&self, name: &str) -> DirRef {
        let root = PathBuf::from(format!("/{name}"));
        let lib = LibraryRepo::create(
            &self.store,
            NewLibrary {
                name: name.into(),
                kind: LibraryKind::Music,
                roots: vec![root.clone()],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap();
        let dir = DirRef {
            library: lib.id,
            abs_path: root.join("d"),
        };
        DirRepo::upsert(&self.store, &dir, None, 0, 0, 0, 1).unwrap();
        dir
    }

    /// An artist with one album of one song. Gives the ids of the artist, the album and the song.
    pub(crate) fn album(
        &self,
        dir: &DirRef,
        artist: &str,
        title: &str,
        year: i32,
        tag: &str,
    ) -> [Id; 3] {
        let mut album = node(
            dir.library,
            ItemKind::Album,
            title,
            Some(ParentRef::InBatch(0)),
        );
        album.year = Some(year);
        let song = song(dir, &format!("{title} song"), ParentRef::InBatch(1), tag);
        let batch = vec![
            node(dir.library, ItemKind::Artist, artist, None),
            album,
            song,
        ];
        let ids = ItemRepo::upsert_batch(&self.store, batch).unwrap();
        ids.try_into().unwrap()
    }

    fn meta(&self, id: Id, patch: MetaPatch) {
        MetaRepo::apply_meta(&self.store, id, patch, 5).unwrap();
    }

    pub(crate) fn genre(&self, id: Id, genre: &str) {
        self.meta(
            id,
            MetaPatch {
                genres: Some(vec![genre.into()]),
                ..MetaPatch::default()
            },
        );
    }

    pub(crate) fn rate(&self, id: Id, rating: &str) {
        self.meta(
            id,
            MetaPatch {
                official_rating: Some(rating.into()),
                ..MetaPatch::default()
            },
        );
    }

    pub(crate) fn person(&self, name: &str, policy: Policy) -> Session {
        let new = NewUser {
            name: name.into(),
            password_hash: None,
            policy,
            now: 1,
        };
        let user = UserRepo::create(&self.store, new).unwrap();
        Session {
            device: Device {
                id: Id::from_bytes([9; 16]),
                user_id: user.id,
                device_id: "d".into(),
                name: "d".into(),
                app: "t".into(),
                app_version: "1".into(),
                token_hash: "h".into(),
                created_at: 1,
                last_seen_at: 1,
                last_ip: None,
                pin_login: false,
            },
            user,
        }
    }

    fn similar(&self, s: &Session, id: Id) -> Vec<String> {
        let mut n = titles(self.core.similar_artists(s, id, 20).unwrap());
        n.sort();
        n
    }

    fn on(&self, s: &Session, id: Id) -> Vec<String> {
        titles(self.core.appears_on(s, id, 50).unwrap())
    }
}

pub(crate) fn titles(v: Vec<ItemView>) -> Vec<String> {
    v.into_iter().map(|v| v.row.title).collect()
}

/// LISA and LiSA are two people: a page, a song's guest and the kin of one are not the other's.
#[test]
fn two_artists_of_one_name_are_not_taken_for_each_other() {
    let l = Lib::new();
    let dir = l.library("one");
    let lisa = l.album(&dir, "LISA", "Alter Ego", 2025, "LISA");
    let jp = l.album(&dir, "LiSA", "LANDER", 2022, "LiSA");
    let band = l.album(&dir, "Uru", "Duets", 2020, "Uru feat. LiSA");
    let us = l.album(&dir, "Money", "Single", 2021, "Money feat. LISA");
    for a in [lisa, jp, band, us] {
        l.genre(a[2], "Pop");
    }
    let s = l.person("all", Policy::default());
    assert_eq!(l.on(&s, lisa[0]), ["Single"]);
    assert_eq!(l.on(&s, jp[0]), ["Duets"]);
    assert_eq!(l.similar(&s, lisa[0]), ["LiSA", "Money", "Uru"]);

    let named = |n: &str| {
        let found = l.core.real_artist_named(&s, n).unwrap();
        found.map(|v| v.row.id)
    };
    assert_eq!(named("LISA"), Some(lisa[0]));
    assert_eq!(named("LiSA"), Some(jp[0]));
    assert_eq!(named("lisa"), None, "either of them");
    assert_eq!(named("URU"), Some(band[0]));
}

#[test]
fn an_artist_has_kin_and_the_albums_of_others_within_what_the_person_may_see() {
    let l = Lib::new();
    let (one, two) = (l.library("one"), l.library("two"));
    let alpha = l.album(&one, "Alpha", "Own", 2001, "Alpha feat. Beta");
    let beta = l.album(&one, "Beta", "Duets", 2010, "Beta feat. Alpha");
    let comp = l.album(&one, "Various Artists", "Hits", 1999, "ALPHA");
    let gamma = l.album(&one, "Gamma", "Trap", 2020, "Gamma feat. Alphabet");
    let delta = l.album(&two, "Delta", "Far", 2022, "Delta (feat. Alpha & Zed)");
    // The same name in the other library is the same person, not somebody else.
    let twin = l.album(&two, "Alpha", "Own Too", 2023, "Alpha feat. Delta");
    for a in [alpha, beta, delta, twin] {
        l.genre(a[2], "Rock");
    }
    l.genre(gamma[2], "Jazz");
    l.genre(comp[2], "Pop");

    let all = l.person("all", Policy::default());
    assert_eq!(l.similar(&all, alpha[0]), ["Beta", "Delta"]);
    assert_eq!(l.on(&all, alpha[0]), ["Far", "Duets", "Hits"]);
    assert_eq!(l.on(&all, gamma[0]), Vec::<String>::new());
    assert_eq!(
        titles(l.core.appears_on(&all, alpha[0], 2).unwrap()).len(),
        2
    );
    assert_eq!(l.core.similar_artists(&all, alpha[0], 1).unwrap().len(), 1);
    // An album is nobody's page.
    assert!(l.core.similar_artists(&all, alpha[1], 20).is_err());
    assert!(l.core.appears_on(&all, alpha[1], 50).is_err());

    let first_only = Policy {
        enable_all_folders: false,
        enabled_folders: vec![one.library],
        ..Policy::default()
    };
    let bob = l.person("bob", first_only);
    assert_eq!(l.similar(&bob, alpha[0]), ["Beta"]);
    assert_eq!(l.on(&bob, alpha[0]), ["Duets", "Hits"]);

    let nothing = Policy {
        enable_all_folders: false,
        ..Policy::default()
    };
    let eve = l.person("eve", nothing);
    assert!(l.core.similar_artists(&eve, alpha[0], 20).is_err());
    assert!(l.core.appears_on(&eve, alpha[0], 50).is_err());

    // Everything is for 6, Beta's album for 16; the child may see up to 12.
    for a in [alpha, beta, comp, gamma, delta, twin] {
        for id in a {
            l.rate(id, "FSK 6");
        }
    }
    l.rate(beta[1], "FSK 16");
    l.rate(beta[2], "FSK 16");
    let child = Policy {
        parental_rating: Some("12".into()),
        ..Policy::default()
    };
    let kid = l.person("kid", child);
    assert_eq!(l.on(&kid, alpha[0]), ["Far", "Hits"]);
    // An artist keeps their row while only the album is rated too high, as in every list.
    assert_eq!(l.similar(&kid, alpha[0]), ["Beta", "Delta"]);
    l.rate(beta[0], "FSK 16");
    assert_eq!(l.similar(&kid, alpha[0]), ["Delta"]);
}

#[test]
fn a_name_the_search_index_does_not_know_is_found_too() {
    let l = Lib::new();
    let one = l.library("one");
    let u2 = l.album(&one, "U2", "War", 1983, "U2");
    l.album(&one, "Mary", "Duets", 2006, "Mary feat. U2");
    let all = l.person("all", Policy::default());
    assert_eq!(l.on(&all, u2[0]), ["Duets"]);
}

/// 5,000 artists, 25,000 albums, 200,000 songs with a genre each; every 40th song names a guest.
/// `cargo nextest run --workspace related_on_a_big --run-ignored only --no-capture`
#[test]
#[ignore = "timing; run on a quiet machine"]
fn related_on_a_big_library() {
    let l = Lib::new();
    let dir = l.library("big");
    let mut firsts = Vec::new();
    for a in 0..5_000usize {
        let name = format!("Artist {a:04}");
        let mut batch = vec![node(dir.library, ItemKind::Artist, &name, None)];
        for b in 0..5 {
            let mut al = node(
                dir.library,
                ItemKind::Album,
                &format!("Album {a}-{b}"),
                Some(ParentRef::InBatch(0)),
            );
            al.year = Some(1980 + (b * 7 + a % 9) as i32);
            batch.push(al);
        }
        for t in 0..40 {
            let tag = if t == 0 {
                format!("{name} feat. Artist {:04}", (a * 7 + 1) % 5_000)
            } else {
                name.clone()
            };
            batch.push(song(
                &dir,
                &format!("Song {a}-{t}"),
                ParentRef::InBatch(1 + t % 5),
                &tag,
            ));
        }
        let ids = ItemRepo::upsert_batch(&l.store, batch).unwrap();
        for id in &ids[6..] {
            l.genre(*id, &format!("Genre {}", a % 40));
        }
        // Some artists carry the genre themselves, as after an edit by hand.
        if a % 10 == 0 {
            l.genre(ids[0], &format!("Genre {}", a % 40));
        }
        firsts.push(ids[0]);
    }
    let s = l.person("all", Policy::default());
    let t = Instant::now();
    l.core.rebuild_music_affinity().unwrap();
    println!("neighbours built (nightly job): {:?}", t.elapsed());
    for a in [firsts[0], firsts[10], firsts[1], firsts[4_001]] {
        let t = Instant::now();
        let kin = l.core.similar_artists(&s, a, 20).unwrap().len();
        let similar = t.elapsed();
        let t = Instant::now();
        let on = l.core.appears_on(&s, a, 50).unwrap().len();
        println!(
            "similar {kin} in {similar:?}, appears on {on} in {:?}",
            t.elapsed()
        );
    }
    let u2 = l.album(&dir, "U2", "War", 1983, "U2");
    let t = Instant::now();
    l.core.appears_on(&s, u2[0], 50).unwrap();
    println!("appears on, a name of two letters: {:?}", t.elapsed());
}
