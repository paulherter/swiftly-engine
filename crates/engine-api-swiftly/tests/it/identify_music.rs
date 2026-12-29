//! Identify for albums and artists on the Swiftly routes (the same `identify/search` and
//! `identify` calls the film sheet uses): administrators only; the candidates are MusicBrainz
//! hits. MusicBrainz is a fake here; its pinning is tested in `engine-meta`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::music_requests::{MusicAlbumHit, MusicArtistHit, MusicIdentifier};
use engine_domain::*;
use serde_json::json;

use crate::common::*;

const GROUP: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";

#[derive(Default)]
struct Fake(Mutex<Vec<String>>);

impl Fake {
    fn log(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
    fn put(&self, s: String) {
        self.0.lock().unwrap().push(s);
    }
}

impl MusicIdentifier for Fake {
    fn search_albums(&self, title: &str, artist: Option<&str>) -> Result<Vec<MusicAlbumHit>> {
        self.put(format!("albums {title} / {artist:?}"));
        Ok(vec![MusicAlbumHit {
            mbid: GROUP.into(),
            title: "OK Computer".into(),
            artist: Some("Radiohead".into()),
            artist_mbid: Some(ARTIST.into()),
            primary_type: Some("Album".into()),
            year: Some(1997),
            release_date: None,
            cover_url: String::new(),
            secondary_types: Vec::new(),
        }])
    }
    fn search_artists(&self, name: &str) -> Result<Vec<MusicArtistHit>> {
        self.put(format!("artists {name}"));
        Ok(vec![MusicArtistHit {
            mbid: ARTIST.into(),
            name: "Radiohead".into(),
            disambiguation: Some("English rock band".into()),
            country: None,
        }])
    }
    fn apply_album(&self, item: Id, group: Option<&str>, release: Option<&str>) -> Result<()> {
        self.put(format!("apply album {item} {group:?} {release:?}"));
        Ok(())
    }
    fn apply_artist(&self, item: Id, artist: &str) -> Result<()> {
        self.put(format!("apply artist {item} {artist}"));
        Ok(())
    }
}

fn container(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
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
        numbers: None,
        confidence: Confidence::Optimistic,
        provider_ids: vec![],
        files: vec![],
    }
}

fn post(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::POST).token(token).json(body)
}

#[tokio::test]
async fn the_identify_sheet_calls_find_and_pin_albums_and_artists() {
    let fake = Arc::new(Fake::default());
    let w = world_music_ident(Arc::clone(&fake) as _);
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
            container(lib.id, ItemKind::Artist, "Radio Head", None),
            container(
                lib.id,
                ItemKind::Album,
                "Ok Comp",
                Some(ParentRef::InBatch(0)),
            ),
        ],
    )
    .unwrap();
    let (artist, album) = (ids[0], ids[1]);
    let (root, bob) = (w.login("root").await, w.login("bob").await);

    for (path, body) in [
        (format!("/admin/items/{album}/identify/search"), json!({})),
        (
            format!("/admin/items/{album}/identify"),
            json!({"id": GROUP}),
        ),
    ] {
        let r = w.send(post(&path, &bob, body)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(fake.log().is_empty());

    // The album's own title and its artist's name are the default search.
    let r = w
        .send(post(
            &format!("/admin/items/{album}/identify/search"),
            &root,
            json!({}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let c = &r.json()["candidates"][0];
    assert_eq!(
        (c["id"].clone(), c["title"].clone(), c["year"].clone()),
        (json!(GROUP), json!("OK Computer"), json!(1997))
    );
    assert_eq!(c["provider"], "musicbrainz_release_group");
    assert_eq!(c["overview"], "Radiohead");
    assert_eq!(c["kind"], "album");
    assert_eq!(fake.log()[0], "albums Ok Comp / Some(\"Radio Head\")");

    let r = w
        .send(post(
            &format!("/admin/items/{artist}/identify/search"),
            &root,
            json!({"name": "Radiohead"}),
        ))
        .await;
    assert_eq!(r.json()["candidates"][0]["overview"], "English rock band");
    assert_eq!(fake.log()[1], "artists Radiohead");

    let r = w
        .send(post(
            &format!("/admin/items/{album}/identify"),
            &root,
            json!({"id": GROUP, "provider": "musicbrainz_release_group"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        fake.log()[2],
        format!("apply album {album} Some(\"{GROUP}\") None")
    );
    let r = w
        .send(post(
            &format!("/admin/items/{artist}/identify"),
            &root,
            json!({"id": ARTIST}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(fake.log()[3], format!("apply artist {artist} {ARTIST}"));
    // No id: a bad request, nothing applied.
    let r = w
        .send(post(
            &format!("/admin/items/{album}/identify"),
            &root,
            json!({"id": "603"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(fake.log().len(), 4);
}
