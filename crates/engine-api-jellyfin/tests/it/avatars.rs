//! User avatars: anonymous GET, upload by self or admin, rejects, the DTO tag.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{Req, get, world_with};
use engine_auth::hash_password;
use engine_domain::{NewUser, Policy, UserRepo};

const PNG: [u8; 16] = [
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R',
];

fn avatar_world() -> (common::World, std::path::PathBuf) {
    let dir = std::env::temp_dir()
        .join(format!(
            "engine-avatars-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ))
        .join("avatars");
    let d = dir.clone();
    (world_with(move |c| c.with_avatar_dir(d)), dir)
}

fn raw(uri: &str, m: Method, token: &str, body: Vec<u8>) -> Req<'static> {
    let mut r = get(uri).method(m).token(token);
    r.body = Some(body);
    r
}

#[tokio::test]
async fn avatar_lifecycle_and_rights() {
    let (w, dir) = avatar_world();
    let (alice, bob) = (w.alice, w.bob);
    let ta = w.login("alice").await;
    let tb = w.login("bob").await;
    let uri = format!("/Users/{alice}/Images/Primary");

    // none yet: anonymous 404, no tag in the DTO
    assert_eq!(w.send(get(&uri)).await.status, StatusCode::NOT_FOUND);
    let me = w.send(get("/Users/Me").token(&ta)).await.json();
    assert!(me.get("PrimaryImageTag").is_none());

    // another user may not upload (403), a bad file is rejected (400)
    let r = w.send(raw(&uri, Method::POST, &tb, PNG.to_vec())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(raw(&uri, Method::POST, &ta, b"GIF89a not allowed".to_vec()))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(raw(&uri, Method::POST, &ta, vec![0xff; 6 * 1024 * 1024]))
        .await;
    assert!(r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(w.send(get(&uri)).await.status, StatusCode::NOT_FOUND);

    // self upload, base64 like Jellyfin clients (PNG signature, base64 of the 16 bytes)
    let b64 = b"iVBORw0KGgoAAAANSUhEUg==".to_vec();
    let r = w.send(raw(&uri, Method::POST, &ta, b64)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w.send(get(&uri)).await; // anonymous
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "image/png");
    assert_eq!(r.body, PNG.to_vec());
    let etag = r.headers["etag"].to_str().unwrap().to_owned();
    let r2 = w.send(get(&uri).header("if-none-match", &etag)).await;
    assert_eq!(r2.status, StatusCode::NOT_MODIFIED);

    // the tag shows in /Users/Me, /Users/{id}, /Users/Public and the login answer
    let tag = w.send(get("/Users/Me").token(&ta)).await.json()["PrimaryImageTag"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(format!("\"{tag}\""), etag);
    let by_id = w
        .send(get(&format!("/Users/{alice}")).token(&ta))
        .await
        .json();
    assert_eq!(by_id["PrimaryImageTag"], tag.as_str());
    let public = w
        .send(get("/Users/Public").peer("192.168.1.20"))
        .await
        .json();
    let a = public
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["Name"] == "alice")
        .unwrap();
    assert_eq!(a["PrimaryImageTag"], tag.as_str());
    let b = public
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["Name"] == "bob")
        .unwrap();
    assert!(b.get("PrimaryImageTag").is_none());
    let tagged = w.send(get(&format!("{uri}?tag={tag}"))).await;
    assert!(
        tagged.headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    // only Primary exists
    assert_eq!(
        w.send(get(&format!("/Users/{alice}/Images/Backdrop")))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // another user cannot delete it; an administrator can replace and delete it
    let r = w.send(raw(&uri, Method::DELETE, &tb, vec![])).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "admin".into(),
            password_hash: Some(hash_password("secret-pass").unwrap()),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    let tadm = w.login("admin").await;
    let r = w
        .send(raw(
            &format!("/Users/{bob}/Images/Primary"),
            Method::POST,
            &tadm,
            PNG.to_vec(),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get(&format!("/Users/{bob}/Images/Primary")))
            .await
            .status,
        StatusCode::OK
    );
    let r = w.send(raw(&uri, Method::DELETE, &tadm, vec![])).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(w.send(get(&uri)).await.status, StatusCode::NOT_FOUND);
    // a second delete: nothing there
    let r = w.send(raw(&uri, Method::DELETE, &ta, vec![])).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // writing needs a token
    let r = w.send(get(&uri).method(Method::POST)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}
