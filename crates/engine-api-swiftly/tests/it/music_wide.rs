//! The wide picture for the head of an artist's page: who may see it, and that nothing of it is ever an error on the page.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_db::Store;
use engine_domain::music_requests::{ArtistWideSource, CoverFut, CoverImage};
use engine_domain::{EngineError, LibraryKind, LibraryRepo, NewLibrary};
use engine_requests::{MusicRequests, MusicRequestsConfig};
use serde_json::json;

use crate::common::{World, get, with_connected_lidarr, world};
use crate::music_api::{Music, add_music};

/// In the library (`add_music`), with this id in its tags.
const ALPHA: &str = "11111111-1111-1111-1111-111111111111";
const STAR: &str = "22222222-2222-2222-2222-222222222222";
const BARE: &str = "33333333-3333-3333-3333-333333333333";
const BROKEN: &str = "44444444-4444-4444-4444-444444444444";

struct Wide;
impl ArtistWideSource for Wide {
    fn wide(&self, mbid: String) -> CoverFut<'_> {
        Box::pin(async move {
            match mbid.as_str() {
                ALPHA | STAR => Ok(Some(CoverImage {
                    bytes: vec![0xFF, 0xD8, 0xFF, 7],
                    content_type: "image/jpeg",
                })),
                BARE => Ok(None),
                _ => Err(EngineError::External {
                    provider: "lidarr".into(),
                }),
            }
        })
    }
}

fn rig(source: bool) -> (World, Music) {
    let store = Store::new();
    store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/media/music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap();
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    });
    let music = with_connected_lidarr(music, &store);
    let mut w = world();
    let m = add_music(&w);
    w.app = w.app.clone().layer(Extension(music));
    if source {
        let s: Arc<dyn ArtistWideSource> = Arc::new(Wide);
        w.app = w.app.clone().layer(Extension(s));
    }
    (w, m)
}

async fn alpha(w: &World, token: &str) -> String {
    let r = w.send(get("/music/artists").token(token)).await.json();
    let all = r["items"].as_array().unwrap();
    let one = all.iter().find(|a| a["mbid"] == ALPHA).unwrap();
    one["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn whoever_sees_the_artist_sees_the_picture() {
    let (w, m) = rig(true);
    let alice = w.login("alice").await;
    let id = alpha(&w, &alice).await;
    let path = format!("/music/artists/{id}/wide");
    // Nobody may request: what is here has nothing to do with it.
    let root = w.login("root").await;
    let off = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 8}}));
    assert_eq!(w.send(off).await.status, StatusCode::OK);
    let r = w.send(get(&path).token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    assert_eq!(r.headers["cache-control"], "private, max-age=86400");
    // Nothing is said about an id the person does not see, or one that is no artist.
    for other in [
        m.hidden.to_string(),
        "0000000000000000000000000000abcd".into(),
    ] {
        let r = w
            .send(get(&format!("/music/artists/{other}/wide")).token(&alice))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{other}");
    }
    assert_eq!(w.send(get(&path)).await.status, StatusCode::UNAUTHORIZED);
    // One who is not here is asked for by the id of the catalogue, by who may request.
    let r = w
        .send(get(&format!("/music-requests/artists/{STAR}/wide")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn without_a_picture_the_page_hears_of_no_error() {
    let (w, _) = rig(true);
    let alice = w.login("alice").await;
    let path = |id: &str| format!("/music-requests/artists/{id}/wide");
    for (id, status) in [
        (STAR, StatusCode::OK),
        (BARE, StatusCode::NO_CONTENT),
        (BROKEN, StatusCode::NO_CONTENT),
        ("not-an-id", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            w.send(get(&path(id)).token(&alice)).await.status,
            status,
            "{id}"
        );
    }
    assert_eq!(
        w.send(get(&path(STAR))).await.status,
        StatusCode::UNAUTHORIZED
    );
    // No source at all.
    let (w, _) = rig(false);
    let alice = w.login("alice").await;
    let id = alpha(&w, &alice).await;
    let r = w
        .send(get(&format!("/music/artists/{id}/wide")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
}
