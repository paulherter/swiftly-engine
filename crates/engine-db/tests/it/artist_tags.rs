//! `ItemRepo::track_artist_tags`: the distinct artist tags of the visible tracks in one read.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::search_text::TitleScope;
use engine_domain::*;

fn node(library: Id, kind: ItemKind, title: &str, parent: Option<usize>) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent: parent.map(ParentRef::InBatch),
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("ck:{title}"),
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

fn with_tag(mut n: ItemUpsert, dir: &DirRef, artist: Option<&str>) -> ItemUpsert {
    n.files = vec![FileUpsert {
        dir: dir.clone(),
        name: format!("{}.mp3", n.title),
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
                artist: artist.map(str::to_owned),
                ..MusicTags::default()
            }),
        }),
        existing_file: None,
    }];
    n
}

#[test]
fn distinct_tags_of_the_selected_tracks_only() {
    let tmp = tempfile::tempdir().unwrap();
    let st = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
    let mk = |name: &str| {
        LibraryRepo::create(
            &st,
            NewLibrary {
                name: name.into(),
                kind: LibraryKind::Music,
                roots: vec![PathBuf::from(format!("/{name}"))],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap()
    };
    let (l1, l2) = (mk("one"), mk("two"));
    let dir = |l: &Library| {
        let d = DirRef {
            library: l.id,
            abs_path: PathBuf::from(format!("/{}/d", l.name)),
        };
        DirRepo::upsert(&st, &d, None, 0, 0, 0, 1).unwrap();
        d
    };
    let (d1, d2) = (dir(&l1), dir(&l2));
    use ItemKind::{Album, Artist, Track};
    ItemRepo::upsert_batch(
        &st,
        vec![
            node(l1.id, Artist, "Band", None),
            node(l1.id, Album, "Alb", Some(0)),
            with_tag(node(l1.id, Track, "t1", Some(1)), &d1, Some("Band feat. X")),
            with_tag(node(l1.id, Track, "t2", Some(1)), &d1, Some("Band feat. X")),
            with_tag(node(l1.id, Track, "t3", Some(1)), &d1, Some("Y")),
            with_tag(node(l1.id, Track, "t4", Some(1)), &d1, None),
            with_tag(node(l1.id, Track, "t5", Some(1)), &d1, Some("  ")),
        ],
    )
    .unwrap();
    ItemRepo::upsert_batch(
        &st,
        vec![
            node(l2.id, Artist, "Other", None),
            node(l2.id, Album, "Alb2", Some(0)),
            with_tag(node(l2.id, Track, "u1", Some(1)), &d2, Some("Elsewhere")),
        ],
    )
    .unwrap();
    let tags = |q: ItemQuery| {
        let mut t = ItemRepo::track_artist_tags(&st, &q).unwrap();
        t.sort();
        t
    };
    let base = ItemQuery {
        recursive: true,
        hide_missing: true,
        ..ItemQuery::default()
    };
    assert_eq!(tags(base.clone()), ["Band feat. X", "Elsewhere", "Y"]);
    let mut one = base.clone();
    one.library = Some(l1.id);
    assert_eq!(tags(one), ["Band feat. X", "Y"]);
    let mut seen = base;
    seen.visibility.libraries = Some(vec![l2.id]);
    assert_eq!(tags(seen.clone()), ["Elsewhere"]);

    // The same tags, each with the album it stands in; a name in the search text narrows them.
    let albums = |q: ItemQuery| {
        let mut t: Vec<(String, String)> = ItemRepo::track_artist_albums(&st, &q)
            .unwrap()
            .into_iter()
            .map(|(tag, a)| (tag, ItemRepo::by_id(&st, a).unwrap().unwrap().title))
            .collect();
        t.sort();
        t
    };
    let pair = |t: &str, a: &str| (t.to_owned(), a.to_owned());
    let mut base = seen.clone();
    base.visibility.libraries = None;
    assert_eq!(
        albums(base.clone()),
        [
            pair("Band feat. X", "Alb"),
            pair("Elsewhere", "Alb2"),
            pair("Y", "Alb")
        ]
    );
    base.search = Some("elsewhere".into());
    assert_eq!(albums(base), [pair("Elsewhere", "Alb2")]);
    assert_eq!(albums(seen), [pair("Elsewhere", "Alb2")]);
}

fn found(st: &Store, text: &str) -> Vec<String> {
    let q = ItemQuery {
        recursive: true,
        search: Some(text.into()),
        limit: 50,
        ..ItemQuery::default()
    };
    let mut t: Vec<String> = ItemRepo::query(st, &q)
        .unwrap()
        .items
        .into_iter()
        .map(|r| r.title)
        .collect();
    t.sort();
    t
}

#[test]
fn the_search_ignores_accents_and_finds_a_song_by_its_guest() {
    let tmp = tempfile::tempdir().unwrap();
    let st = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/m")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let dir = DirRef {
        library: lib.id,
        abs_path: PathBuf::from("/m/d"),
    };
    DirRepo::upsert(&st, &dir, None, 0, 0, 0, 1).unwrap();
    use ItemKind::{Album, Artist, Track};
    ItemRepo::upsert_batch(
        &st,
        vec![
            node(lib.id, Artist, "Die Ärzte", None),
            node(lib.id, Album, "Geräusch", Some(0)),
            with_tag(
                node(lib.id, Track, "Eins", Some(1)),
                &dir,
                Some("Die Ärzte"),
            ),
            with_tag(
                node(lib.id, Track, "Zwei", Some(1)),
                &dir,
                Some("Die Ärzte feat. Björk"),
            ),
        ],
    )
    .unwrap();
    for text in ["gerausch", "GERÄUSCH", "Gera\u{308}usch"] {
        assert_eq!(found(&st, text), ["Geräusch"], "{text}");
    }
    // Two letters go another way than the index.
    assert_eq!(found(&st, "ge"), ["Geräusch"]);
    assert_eq!(found(&st, "bjork"), ["Zwei"]);
    for scope in [TitleScope::Start("zw".into()), TitleScope::All] {
        let rows = ItemRepo::titles_like(&st, &[Track], &scope).unwrap();
        let song = rows.iter().find(|r| r.title == "Zwei").unwrap();
        assert_eq!(song.artist.as_deref(), Some("Die Ärzte feat. Björk"));
        assert_eq!(song.above, ["Geräusch", "Die Ärzte"]);
    }
    // The album artist is found as such, not with every song of theirs that names nobody else.
    assert_eq!(found(&st, "arzte"), ["Die Ärzte", "Zwei"]);

    // Built anew by a second run of the script, nothing doubles and nothing is lost.
    st.db()
        .write_blocking(|tx| {
            tx.conn()
                .execute_batch(include_str!(
                    "../../migrations/0055_search_accents_guests.sql"
                ))
                .map_err(|e| EngineError::Db(e.to_string()))
        })
        .unwrap();
    assert_eq!(found(&st, "bjork"), ["Zwei"]);
    assert_eq!(found(&st, "gerausch"), ["Geräusch"]);
}
