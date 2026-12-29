//! D7: administrators correct the tags of an album, a track or an artist in the database
//! (`PATCH /admin/items/{id}`). The fake records what the core hands to the metadata store; the
//! database side (lock, rescan) is tested in `engine-db`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::json;

use crate::common::*;

#[derive(Default)]
struct Rec(Mutex<Vec<String>>);

impl Rec {
    fn log(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl MetaRepo for Rec {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_meta(&self, _: Id, p: MetaPatch, _: Vec<String>, _: i64) -> Result<Vec<String>> {
        let f = patch_fields(&p);
        self.0.lock().unwrap().push(format!(
            "meta {} title={:?} year={:?} genres={:?}",
            f.join(","),
            p.title,
            p.year,
            p.genres
        ));
        Ok(f)
    }
    fn edit_music(&self, _: Id, e: MusicFieldEdit) -> Result<Vec<String>> {
        self.0.lock().unwrap().push(format!("music {e:?}"));
        Ok(vec![])
    }
    fn edit_music_batch(&self, steps: Vec<MusicEditStep>, _: i64) -> Result<Vec<Vec<String>>> {
        let line: Vec<String> = steps
            .iter()
            .map(|s| format!("{} title={:?} {:?}", s.item, s.patch.title, s.music))
            .collect();
        self.0
            .lock()
            .unwrap()
            .push(format!("batch {}", line.join(" | ")));
        Ok(steps.iter().map(|_| vec!["x".to_owned()]).collect())
    }
    fn values(&self, _: Id, _: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
}

fn node(
    lib: Id,
    kind: ItemKind,
    title: &str,
    parent: Option<ParentRef>,
    n: Option<Numbers>,
) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("{kind:?}:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: n,
        confidence: Confidence::Optimistic,
        provider_ids: vec![],
        files: vec![],
    }
}

fn patch(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::PATCH).token(token).json(body)
}

#[tokio::test]
async fn only_an_administrator_edits_album_track_and_artist_tags() {
    let rec = Arc::new(Rec::default());
    let w = world_meta(Arc::clone(&rec) as _);
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![w.root.join("music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            node(lib.id, ItemKind::Artist, "Band", None, None),
            node(
                lib.id,
                ItemKind::Album,
                "Alb",
                Some(ParentRef::InBatch(0)),
                None,
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Song",
                Some(ParentRef::InBatch(1)),
                Some(Numbers {
                    season: Some(1),
                    episode: Some(1),
                    ..Numbers::default()
                }),
            ),
        ],
    )
    .unwrap();
    let (artist, album, track) = (ids[0], ids[1], ids[2]);
    let (root, bob) = (w.login("root").await, w.login("bob").await);

    // Not an administrator: 403, nothing written.
    let r = w
        .send(patch(
            &format!("/admin/items/{album}"),
            &bob,
            json!({"title": "X"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.log().is_empty());

    // Album: title, year, genres and the album artist.
    let r = w
        .send(patch(
            &format!("/admin/items/{album}"),
            &root,
            json!({"title": "Right", "year": 1999, "genres": ["Jazz"], "albumArtist": "Other Band"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.json());
    let log = rec.log();
    assert!(log[0].starts_with("meta "), "{log:?}");
    assert!(log[0].contains("title=Some(\"Right\") year=Some(1999) genres=Some([\"Jazz\"])"));
    assert!(
        log[1].contains("album_artist: Some(\"Other Band\")"),
        "{log:?}"
    );

    // Track: name, number, disc and artist.
    let r = w
        .send(patch(
            &format!("/admin/items/{track}"),
            &root,
            json!({"title": "Better", "trackNumber": 4, "disc": 2, "trackArtist": "Guest"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let log = rec.log();
    assert!(log[2].contains("title=Some(\"Better\")"));
    assert!(
        log[3].contains("disc: Some(2), number: Some(4), track_artist: Some(\"Guest\")"),
        "{log:?}"
    );

    // Artist: name and genres go the normal way.
    let r = w
        .send(patch(
            &format!("/admin/items/{artist}"),
            &root,
            json!({"title": "The Band", "genres": ["Rock"]}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(rec.log()[4].contains("title=Some(\"The Band\")"));

    // A field that does not belong to the kind, or a bad number, is a bad request.
    for (id, body) in [
        (album, json!({"trackNumber": 1})),
        (track, json!({"albumArtist": "X"})),
        (artist, json!({"trackArtist": "X"})),
        (track, json!({"disc": 0})),
        (track, json!({"trackNumber": 100000})),
        (album, json!({"albumArtist": "  "})),
    ] {
        let r = w
            .send(patch(&format!("/admin/items/{id}"), &root, body.clone()))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(rec.log().len(), 5);
}

fn music_world(rec: Arc<Rec>) -> (World, Vec<Id>) {
    let w = world_meta(rec as _);
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![w.root.join("music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let n = |i: u32| {
        Some(Numbers {
            season: Some(1),
            episode: Some(i),
            ..Numbers::default()
        })
    };
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            node(lib.id, ItemKind::Artist, "Band", None, None),
            node(
                lib.id,
                ItemKind::Album,
                "Alb",
                Some(ParentRef::InBatch(0)),
                None,
            ),
            node(
                lib.id,
                ItemKind::Track,
                "One",
                Some(ParentRef::InBatch(1)),
                n(1),
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Two",
                Some(ParentRef::InBatch(1)),
                n(2),
            ),
            node(
                lib.id,
                ItemKind::Album,
                "Other",
                Some(ParentRef::InBatch(0)),
                None,
            ),
            node(
                lib.id,
                ItemKind::Track,
                "Far",
                Some(ParentRef::InBatch(4)),
                n(1),
            ),
            node(lib.id, ItemKind::Artist, "Lonely", None, None),
        ],
    )
    .unwrap();
    (w, ids)
}

#[tokio::test]
async fn an_album_and_its_tracks_are_saved_in_one_call() {
    let rec = Arc::new(Rec::default());
    let (w, ids) = music_world(Arc::clone(&rec));
    let (album, one, two, far) = (ids[1], ids[2], ids[3], ids[5]);
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let uri = format!("/admin/items/{album}");
    let body = json!({"title": "Right", "albumArtist": "Other Band", "tracks": [
        {"id": one, "title": "First", "trackNumber": 3},
        {"id": two, "disc": 2, "trackArtist": "Guest"}]});
    let r = w.send(patch(&uri, &bob, body.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.log().is_empty());
    let r = w.send(patch(&uri, &root, body)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.json());
    let log = rec.log();
    assert_eq!(log.len(), 1, "{log:?}");
    let steps: Vec<&str> = log[0].trim_start_matches("batch ").split(" | ").collect();
    assert_eq!(steps.len(), 3, "{log:?}");
    assert!(steps[0].starts_with(&album.to_string()) && steps[0].contains("Some(\"Right\")"));
    assert!(steps[0].contains("album_artist: Some(\"Other Band\")"));
    assert!(steps[1].contains("Some(\"First\")") && steps[1].contains("number: Some(3)"));
    assert!(
        steps[2].contains("disc: Some(2)") && steps[2].contains("track_artist: Some(\"Guest\")")
    );

    // A track of another album, a twice named track, a bad number: 400 and nothing written.
    for tracks in [
        json!([{"id": far, "title": "X"}]),
        json!([{"id": one, "title": "X"}, {"id": one, "title": "Y"}]),
        json!([{"id": one, "title": "X"}, {"id": two, "disc": 0}]),
        json!([{"id": album, "title": "X"}]),
    ] {
        let r = w
            .send(patch(&uri, &root, json!({"title": "Z", "tracks": tracks})))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{tracks}");
    }
    assert_eq!(rec.log().len(), 1);
}

#[tokio::test]
async fn an_artist_without_albums_is_not_listed() {
    let (w, _ids) = music_world(Arc::new(Rec::default()));
    let root = w.login("root").await;
    let v = w.send(get("/music/artists").token(&root)).await.json();
    let names: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Band"]);
    assert_eq!(v["total"], 1);
}
