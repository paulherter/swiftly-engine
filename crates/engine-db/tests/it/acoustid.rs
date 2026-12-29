//! AcoustID results (migration 0040) against a real database: which tracks wait, that a result is
//! kept (nothing is fingerprinted twice), that ids are written only where the item has none, and
//! that accepting an uncertain result puts its ids in use.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::acoustid::*;
use engine_domain::*;

fn track(
    st: &Store,
    lib: Id,
    name: &str,
    tags: MusicTags,
    ids: Vec<(Provider, String)>,
) -> (Id, Id) {
    let dref = DirRef {
        library: lib,
        abs_path: PathBuf::from("/music/x"),
    };
    DirRepo::upsert(st, &dref, None, 1, 1, 0, 1).unwrap();
    let item = ItemRepo::upsert_batch(
        st,
        vec![ItemUpsert {
            library: lib,
            kind: ItemKind::Track,
            parent: None,
            existing: None,
            logical_key: format!("track:{name}"),
            content_key: format!("ck:{name}"),
            title: name.into(),
            original_title: None,
            sort_title: name.to_lowercase(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: ids,
            files: vec![FileUpsert {
                dir: dref,
                name: format!("{name}.mp3"),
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
                    duration_ms: Some(200_000),
                    tags: Some(tags),
                    ..Tier1Info::default()
                }),
                existing_file: None,
            }],
        }],
    )
    .unwrap()[0];
    let f = ItemRepo::by_id(st, item).unwrap().unwrap().files[0].id;
    (item, f)
}

fn cand(score: f64) -> AcoustCandidate {
    AcoustCandidate {
        score,
        recording_id: "b1a9c0e9-d987-4042-ae91-78d6a3267d69".into(),
        release_id: Some("6b9f3b3e-2d56-4c0f-9d9e-0c7f5b0a1111".into()),
        title: "Song".into(),
        artist: "Band".into(),
        album: Some("Album".into()),
    }
}

fn row(item: Id, file: Id, state: AcoustState, c: Option<AcoustCandidate>, at: i64) -> AcoustRow {
    AcoustRow {
        file_id: file,
        item_id: item,
        state,
        candidate: c,
        checked_at: at,
        file_name: "x.mp3".into(),
    }
}

fn refs(st: &Store, item: Id) -> Vec<(String, String)> {
    let b = item.as_bytes().to_vec();
    st.db()
        .read_blocking(move |c| {
            let mut q = c
                .prepare("SELECT provider, external_id FROM provider_ref WHERE item_id = ?1 ORDER BY provider")
                .map_err(engine_db::sql::map_sql)?;
            let r = q
                .query_map([b], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(engine_db::sql::map_sql)?;
            Ok(r.map(|x| x.unwrap()).collect())
        })
        .unwrap()
}

#[test]
fn results_are_kept_ids_never_override_and_accept_puts_ids_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "M".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let weak = MusicTags::default();
    let (a, fa) = track(&st, lib.id, "a", weak.clone(), vec![]);
    let (b, fb) = track(&st, lib.id, "b", weak.clone(), vec![]);
    let own = "11111111-2222-3333-4444-555555555555".to_owned();
    let (c, fc) = track(
        &st,
        lib.id,
        "c",
        weak,
        vec![(Provider::MusicBrainzTrack, own.clone())],
    );

    // The track that already has an id is never queued.
    let todo = AcoustRepo::todo(&st, 10, 50).unwrap();
    let files: Vec<Id> = todo.iter().map(|t| t.file_id).collect();
    assert!(
        files.contains(&fa) && files.contains(&fb) && !files.contains(&fc),
        "{files:?}"
    );
    assert_eq!(todo[0].duration_ms, Some(200_000));
    assert!(tags_of_probe(todo[0].probe_json.as_deref()).is_some());

    // A sure match is stored and its ids are used.
    AcoustRepo::save(
        &st,
        &row(a, fa, AcoustState::Matched, Some(cand(0.95)), 100),
    )
    .unwrap();
    assert_eq!(refs(&st, a).len(), 3);
    // An uncertain one is stored but its ids are not used yet.
    AcoustRepo::save(&st, &row(b, fb, AcoustState::Unsure, Some(cand(0.7)), 100)).unwrap();
    assert!(refs(&st, b).is_empty());
    // Both are cached: not queued again.
    let files: Vec<Id> = AcoustRepo::todo(&st, 10, 50)
        .unwrap()
        .iter()
        .map(|t| t.file_id)
        .collect();
    assert!(!files.contains(&fa) && !files.contains(&fb));

    let n = AcoustRepo::counts(&st).unwrap();
    assert_eq!((n.matched, n.unsure), (1, 1));
    let list = AcoustRepo::unsure(&st, 10).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].candidate.as_ref().unwrap().title, "Song");

    // Accept: ids go in use, the list is empty, a second accept finds nothing.
    assert!(AcoustRepo::accept(&st, fb, 200).unwrap());
    assert_eq!(refs(&st, b).len(), 3);
    assert!(AcoustRepo::unsure(&st, 10).unwrap().is_empty());
    assert!(!AcoustRepo::accept(&st, fb, 300).unwrap());
    assert!(
        !AcoustRepo::accept(&st, fa, 300).unwrap(),
        "a sure match is not on the list"
    );

    // An id that is already there is never replaced.
    AcoustRepo::save(
        &st,
        &row(c, fc, AcoustState::Matched, Some(cand(0.99)), 400),
    )
    .unwrap();
    let r = refs(&st, c);
    assert!(r.contains(&("musicbrainz_track".into(), own)), "{r:?}");

    // A failed file waits a week, then comes back.
    let (d, fd) = track(&st, lib.id, "d", MusicTags::default(), vec![]);
    AcoustRepo::save(&st, &row(d, fd, AcoustState::Failed, None, 1_000)).unwrap();
    let at = |now| -> bool {
        AcoustRepo::todo(&st, now, 50)
            .unwrap()
            .iter()
            .any(|t| t.file_id == fd)
    };
    assert!(!at(2_000));
    assert!(at(1_000 + RETRY_MS + 1));
}
