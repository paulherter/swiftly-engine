//! Identify for albums and artists over the Jellyfin routes (`/Items/RemoteSearch/MusicAlbum`,
//! `/MusicArtist`, `/Apply/{id}`): the answer has the shape of Jellyfin's `RemoteSearchResult`,
//! administrators only. The MusicBrainz side is a fake; its pinning is tested in `engine-meta`.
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
struct Fake {
    log: Mutex<Vec<String>>,
}

impl Fake {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    fn put(&self, s: String) {
        self.log.lock().unwrap().push(s);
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
            country: Some("GB".into()),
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

#[tokio::test]
async fn album_and_artist_search_answer_like_jellyfin_and_apply_pins_for_administrators_only() {
    let fake = Arc::new(Fake::default());
    let f2 = Arc::clone(&fake);
    let w = world_with(move |c| c.with_music_identifier(f2));
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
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
    let (tok, bob) = (w.login("alice").await, w.login("bob").await);
    let post = |uri: &str, t: &str, body: serde_json::Value| {
        get(uri).method(Method::POST).token(t).json(body)
    };

    let q = json!({"SearchInfo": {"Name": "Ok Comp", "AlbumArtists": ["Radio Head"], "ProviderIds": {}},
        "SearchProviderName": "MusicBrainz", "IncludeDisabledProviders": true});
    let r = w
        .send(post("/Items/RemoteSearch/MusicAlbum", &bob, q.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(post("/Items/RemoteSearch/MusicAlbum", &tok, q))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j[0]["Name"], "OK Computer");
    assert_eq!(j[0]["ProductionYear"], 1997);
    assert_eq!(j[0]["SearchProviderName"], "MusicBrainz");
    assert_eq!(j[0]["ProviderIds"]["MusicBrainzReleaseGroup"], GROUP);
    assert_eq!(j[0]["AlbumArtist"]["Name"], "Radiohead");
    assert_eq!(
        j[0]["AlbumArtist"]["ProviderIds"]["MusicBrainzArtist"],
        ARTIST
    );
    assert_eq!(j[0]["Artists"][0]["Name"], "Radiohead");
    assert_eq!(fake.log()[0], "albums Ok Comp / Some(\"Radio Head\")");

    let r = w
        .send(post(
            "/Items/RemoteSearch/MusicArtist",
            &tok,
            json!({"SearchInfo": {"Name": "Radio Head"}}),
        ))
        .await;
    let j = r.json();
    assert_eq!(j[0]["Name"], "Radiohead");
    assert_eq!(j[0]["Overview"], "English rock band");
    assert_eq!(j[0]["ProviderIds"]["MusicBrainzArtist"], ARTIST);
    let r = w
        .send(post(
            "/Items/RemoteSearch/MusicArtist",
            &tok,
            json!({"SearchInfo": {}}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Apply: a non-administrator is refused, the ids of the result re-match the item.
    let body = json!({"Name": "OK Computer", "ProviderIds": {"MusicBrainzReleaseGroup": GROUP}});
    let uri = format!("/Items/RemoteSearch/Apply/{album}?replaceAllImages=true");
    assert_eq!(
        w.send(post(&uri, &bob, body.clone())).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.send(post(&uri, &tok, body.clone())).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        fake.log().last().unwrap(),
        &format!("apply album {album} Some(\"{GROUP}\") None")
    );
    let r = w
        .send(post(
            &format!("/Items/RemoteSearch/Apply/{artist}"),
            &tok,
            json!({"ProviderIds": {"MusicBrainzArtist": ARTIST}}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        fake.log().last().unwrap(),
        &format!("apply artist {artist} {ARTIST}")
    );
    // An artist id on an album, and a text that is no id: refused, nothing applied.
    let n = fake.log().len();
    let r = w
        .send(post(
            &format!("/Items/RemoteSearch/Apply/{album}"),
            &tok,
            json!({"ProviderIds": {"MusicBrainzArtist": ARTIST}}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(post(
            &format!("/Items/RemoteSearch/Apply/{album}"),
            &tok,
            json!({"ProviderIds": {"MusicBrainzReleaseGroup": "../x"}}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(fake.log().len(), n);
}
