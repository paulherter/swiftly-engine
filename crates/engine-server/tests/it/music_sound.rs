//! Songs that sound alike on the real store: the radio and "similar" go by what the job heard, never
//! past what a person may see, and quickly in a big library.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Instant;

use engine_core::Session;
use engine_domain::soundprint::{DIMS, Sound, SoundRepo};
use engine_domain::*;
use rusqlite::{Connection, params};

use crate::artist_related::{Lib, titles};

/// A sound that lies `off` beside the usual in every number.
fn sound(off: f32) -> Sound {
    const USUAL: [f32; 6] = [7.0, -0.6, -0.6, -0.9, -1.2, -0.9];
    std::array::from_fn(|d| USUAL.get(d).copied().unwrap_or(0.5) + off * 0.6)
}

/// An album of one song by an artist of its own, and what the song sounds like.
fn heard(l: &Lib, dir: &DirRef, name: &str, off: f32) -> [Id; 3] {
    let ids = l.album(dir, name, &format!("{name} album"), 2000, name);
    let todo = SoundRepo::todo(&l.store, 1, 10).unwrap();
    assert_eq!(todo.len(), 1, "the new song waits: {todo:?}");
    SoundRepo::save(&l.store, todo[0].file, Some(&sound(off)), 1).unwrap();
    ids
}

fn radio(l: &Lib, s: &Session, seed: Id) -> Vec<Id> {
    l.core.music_radio(s, Some(seed), None, &[], 20, 0).unwrap()
}

#[test]
fn what_sounds_alike_comes_first_and_the_switch_ends_it() {
    let l = Lib::new();
    let dir = l.library("one");
    let quiet = heard(&l, &dir, "Quiet", 1.0);
    let loud: Vec<_> = (0..4)
        .map(|n| heard(&l, &dir, &format!("Loud {n}"), -1.0))
        .collect();
    let soft: Vec<_> = (0..4)
        .map(|n| heard(&l, &dir, &format!("Soft {n}"), 0.9 - 0.01 * n as f32))
        .collect();
    let s = l.person("all", Policy::default());
    // No genre, the same year, every song of another artist: only the sound tells them apart.
    let got = radio(&l, &s, quiet[2]);
    assert_eq!(got.len(), 9);
    assert_eq!(got[0], quiet[2]);
    for a in &soft {
        assert!(got[1..5].contains(&a[2]), "the soft ones come first");
    }
    for (kind, seed, want) in [
        (0, quiet[0], &soft),
        (1, quiet[1], &soft),
        (2, quiet[2], &soft),
    ] {
        let near = l.core.similar(&s, seed, 4).unwrap();
        let near: Vec<Id> = near.into_iter().map(|v| v.row.id).collect();
        let want: Vec<Id> = want.iter().map(|a| a[kind]).collect();
        assert_eq!(near, want, "artist, album, song: {kind}");
    }
    let artists = titles(l.core.similar_artists(&s, quiet[0], 20).unwrap());
    assert_eq!(artists, ["Soft 0", "Soft 1", "Soft 2", "Soft 3"]);
    // Off: nothing is known about the sound, as before.
    l.core
        .settings()
        .set_bool(engine_core::settings::Key::MusicSound, false, 1)
        .unwrap();
    assert!(l.core.music_sound_index().is_none());
    assert!(l.core.similar(&s, quiet[2], 4).unwrap().is_empty());
    assert_eq!(radio(&l, &s, loud[0][2]).len(), 9);
}

#[test]
fn what_a_person_may_not_see_is_no_neighbour() {
    let l = Lib::new();
    let (one, two) = (l.library("one"), l.library("two"));
    let seed = heard(&l, &one, "Seed", 1.0);
    let other = heard(&l, &two, "Elsewhere", 1.0);
    let adult = heard(&l, &one, "Adult", 0.99);
    let fine = heard(&l, &one, "Fine", 0.9);
    for a in [seed, fine, other] {
        l.rate(a[2], "FSK 6");
    }
    for id in adult {
        l.rate(id, "FSK 18");
    }
    let only_one = Policy {
        enable_all_folders: false,
        enabled_folders: vec![one.library],
        ..Policy::default()
    };
    let bob = l.person("bob", only_one.clone());
    let kid = l.person(
        "kid",
        Policy {
            parental_rating: Some("12".into()),
            ..only_one
        },
    );
    for (who, hidden) in [(&bob, vec![other]), (&kid, vec![other, adult])] {
        let songs = radio(&l, who, seed[2]);
        let near = l.core.similar(who, seed[2], 20).unwrap();
        let near: Vec<Id> = near.iter().map(|v| v.row.id).collect();
        assert!(songs.contains(&fine[2]) && near.contains(&fine[2]));
        for h in hidden {
            assert!(!songs.contains(&h[2]) && !near.contains(&h[2]));
        }
    }
}

#[test]
fn described_songs_do_not_wait_again_and_failed_ones_do_after_a_week() {
    let l = Lib::new();
    let dir = l.library("one");
    heard(&l, &dir, "Done", 0.0);
    l.album(&dir, "Broken", "B", 2000, "Broken");
    let todo = |now| SoundRepo::todo(&l.store, now, 10).unwrap();
    assert_eq!(todo(1).len(), 1);
    SoundRepo::save(&l.store, todo(1)[0].file, None, 1).unwrap();
    assert!(todo(1000).is_empty());
    assert_eq!(todo(8 * 24 * 3600 * 1000).len(), 1);
    let c = SoundRepo::counts(&l.store, 1000).unwrap();
    assert_eq!((c.described, c.waiting), (1, 0));
}

fn id(kind: u8, n: u32) -> Id {
    let mut b = [0u8; 16];
    b[0] = kind;
    // Spread, as real ids are.
    b[1..5].copy_from_slice(&n.wrapping_mul(2_654_435_761).to_be_bytes());
    b[5..9].copy_from_slice(&n.to_be_bytes());
    Id::from_bytes(b)
}

/// 50 000 songs of 4 000 artists, all described.
fn big(l: &Lib, library: Id) {
    const GENRES: [&str; 12] = [
        "Rock", "Pop", "Jazz", "Metal", "Folk", "Soul", "Punk", "Blues", "Techno", "House", "Rap",
        "Country",
    ];
    let c = Connection::open(l._tmp.path().join("e.db")).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(20)).unwrap();
    c.execute_batch("PRAGMA foreign_keys = OFF; BEGIN IMMEDIATE")
        .unwrap();
    let dir: Vec<u8> = c.query_row("SELECT id FROM dir", [], |r| r.get(0)).unwrap();
    let item = |me: Id, kind: &str, parent: Option<Id>, n: u32| {
        c.prepare_cached(
            "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, sort_title, \
             confidence, added_at, modified_at, runtime_ms, year, rev) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, ?5, 'strict', 1, 1, 200000, ?6, 1)",
        )
        .unwrap()
        .execute(params![
            me.as_bytes().as_slice(),
            library.as_bytes().as_slice(),
            kind,
            parent.map(|p| p.as_bytes().to_vec()),
            format!("{kind} {n}"),
            1960 + n % 60
        ])
        .unwrap();
    };
    for a in 0..4_000 {
        item(id(1, a), "artist", None, a);
    }
    for a in 0..5_000 {
        item(id(2, a), "album", Some(id(1, a % 4_000)), a);
    }
    for t in 0..50_000u32 {
        let me = id(3, t);
        item(me, "track", Some(id(2, t % 5_000)), t);
        let blob = me.as_bytes().as_slice();
        c.prepare_cached("INSERT INTO file(id, dir_id, name, size, mtime_ns, kind, item_id) VALUES (?1, ?2, ?3, 1, 1, 'audio', ?1)")
            .unwrap()
            .execute(params![blob, dir, format!("{t}.mp3")])
            .unwrap();
        c.prepare_cached("INSERT INTO item_value(item_id, kind, value) VALUES (?1, 'genre', ?2)")
            .unwrap()
            .execute(params![blob, GENRES[(t % 5_000 % 4_000 % 12) as usize]])
            .unwrap();
        let s: [f32; DIMS] =
            std::array::from_fn(|d| ((t as usize * (d * 7 + 13) + d * d) % 997) as f32 / 400.0);
        let s: Vec<u8> = s.iter().flat_map(|x| x.to_le_bytes()).collect();
        c.prepare_cached(
            "INSERT INTO track_sound(file_id, version, sound, measured_at) VALUES (?1, 1, ?2, 1)",
        )
        .unwrap()
        .execute(params![blob, s])
        .unwrap();
    }
    c.execute_batch("COMMIT; ANALYZE").unwrap();
}

/// Run on a quiet machine: `cargo test -p engine-server --test it -- --ignored --nocapture fifty`.
#[test]
#[ignore = "timing; run on a quiet machine"]
fn similar_to_a_song_among_fifty_thousand_takes_under_50_ms() {
    let l = Lib::new();
    let dir = l.library("one");
    big(&l, dir.library);
    let s = l.person("all", Policy::default());
    let off = |on: bool| {
        let key = engine_core::settings::Key::MusicSound;
        l.core.settings().set_bool(key, !on, 1).unwrap();
    };
    off(true);
    for when in ["first", "second"] {
        let t = Instant::now();
        l.core
            .music_radio(&s, Some(id(3, 5)), None, &[], 40, 0)
            .unwrap();
        println!(
            "without the index, {when} radio: {} ms",
            t.elapsed().as_millis()
        );
    }
    off(false);
    let t = Instant::now();
    let index = l.core.music_sound_index().unwrap();
    assert_eq!(index.described(), 50_000);
    println!("index read once: {} ms", t.elapsed().as_millis());
    let median = |name: &str, f: &dyn Fn(u32)| {
        let mut ms: Vec<f64> = (0..21)
            .map(|n| {
                let t = Instant::now();
                f(n * 2_311);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        println!("{name}: first {:.1} ms", ms[0]);
        ms.sort_by(f64::total_cmp);
        println!("{name}: median {:.1} ms, slowest {:.1} ms", ms[10], ms[20]);
        ms[10]
    };
    let all = [
        median("index alone", &|n| {
            assert!(!index.near_track(id(3, n), 50).is_empty());
        }),
        median("radio of 40 from a song", &|n| {
            assert_eq!(
                l.core
                    .music_radio(&s, Some(id(3, n)), None, &[], 40, 0)
                    .unwrap()
                    .len(),
                40
            );
        }),
        median("radio of 40 from an artist", &|n| {
            let seed = Some(id(1, n % 4_000));
            assert_eq!(
                l.core
                    .music_radio(&s, seed, None, &[], 40, 0)
                    .unwrap()
                    .len(),
                40
            );
        }),
        median("similar songs", &|n| {
            assert_eq!(l.core.similar(&s, id(3, n), 12).unwrap().len(), 12);
        }),
        median("similar albums", &|n| {
            assert_eq!(l.core.similar(&s, id(2, n % 5_000), 12).unwrap().len(), 12);
        }),
        median("similar artists", &|n| {
            assert!(!l.core.similar(&s, id(1, n % 4_000), 12).unwrap().is_empty());
        }),
    ];
    assert!(all.iter().all(|ms| *ms < 50.0), "{all:?}");
}
