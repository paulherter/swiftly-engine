//! COMPAT-2: the spots of Swiftfin, Kodi and Android TV that a status check cannot judge: what the
//! answer looks like, and that the sign-in header each app really writes (Kodi: unquoted values) works.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::json;

/// jellyfin-kodi `_authorization`: values are not quoted, UserId and Token follow once signed in.
fn kodi(token: Option<(&str, &str)>) -> String {
    let t = token
        .map(|(u, t)| format!(", UserId={u}, Token={t}"))
        .unwrap_or_default();
    format!(
        "MediaBrowser Client=Jellyfin%20for%20Kodi, Device=Living%20room, DeviceId=kodi-1, Version=1.2.3{t}"
    )
}

fn with_auth(uri: &str, auth: String) -> Req<'static> {
    Req {
        headers: vec![("authorization", auth)],
        ..get(uri)
    }
}

#[tokio::test]
async fn kodi_signs_in_with_lowercase_body_key_and_unquoted_header() {
    let w = world();
    let mut login = with_auth("/users/authenticatebyname", kodi(None)).method(Method::POST);
    login = login.json(json!({"username": "alice", "Pw": "secret-pass"}));
    let r = w.send(login).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let j = r.json();
    let (tok, uid) = (
        j["AccessToken"].as_str().unwrap().to_owned(),
        j["User"]["Id"].as_str().unwrap().to_owned(),
    );
    let r = w
        .send(with_auth("/Users/Me", kodi(Some((&uid, &tok)))))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["Name"], json!("alice"));
    // Capabilities with comma strings instead of arrays, both spellings of the list.
    for body in [
        json!({"PlayableMediaTypes": "Audio,Video", "SupportsMediaControl": true, "SupportedCommands": "MoveUp,Select,Play"}),
        json!({"PlayableMediaTypes": "Audio, Video", "SupportsMediaControl": false}),
    ] {
        let r = w
            .send(
                with_auth("/Sessions/Capabilities/Full", kodi(Some((&uid, &tok))))
                    .method(Method::POST)
                    .json(body),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::NO_CONTENT,
            "{}",
            String::from_utf8_lossy(&r.body)
        );
    }
}

#[tokio::test]
async fn item_id_as_media_source_streams_the_file_and_images_are_listed() {
    let w = world();
    let t = w.login("alice").await;
    // Kodi / Swiftfin build `.../stream?static=true&MediaSourceId=<item>&ApiKey=<token>`.
    let uri = format!(
        "/Videos/{}/stream?static=true&MediaSourceId={}&ApiKey={t}",
        w.movie, w.movie
    );
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&uri)
        })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE));
    // The picture list is an array (empty when the item has no picture file).
    let r = w
        .send(get(&format!("/Items/{}/Images", w.movie)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json().is_array());
    // Recommendations and the old per-user suggestions answer in the shape Kodi reads.
    let r = w
        .send(get("/Movies/Recommendations?UserId=x").token(&t))
        .await;
    assert_eq!((r.status, r.json()), (StatusCode::OK, json!([])));
    let r = w
        .send(get(&format!("/Users/{}/Suggestions?Type=Movie", w.alice)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["Items"].is_array());
    // Swiftfin / Android TV read the avatar through /UserImage; no avatar set means 404, never 405.
    let r = w
        .send(get(&format!("/UserImage?userId={}", w.alice)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
