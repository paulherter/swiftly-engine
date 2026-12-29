//! AcoustID on the admin music page: only administrators, the key goes in and never comes back,
//! the uncertain list and the one-click accept.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_api_swiftly::{AcoustAdmin, AcoustStatus};
use engine_domain::Id;
use engine_domain::Result;
use engine_domain::acoustid::{AcoustCandidate, AcoustCounts, AcoustRow, AcoustState};
use serde_json::json;

use crate::common::{get, world};

#[derive(Default)]
struct Fake {
    key: Mutex<Option<String>>,
    unsure: Mutex<Vec<AcoustRow>>,
}

impl AcoustAdmin for Fake {
    fn status(&self) -> Result<AcoustStatus> {
        Ok(AcoustStatus {
            key_set: self.key.lock().unwrap().is_some(),
            fingerprints_possible: true,
            problem: None,
            counts: AcoustCounts {
                matched: 2,
                accepted: 1,
                unsure: self.unsure.lock().unwrap().len() as u32,
                ..AcoustCounts::default()
            },
        })
    }
    fn set_key(&self, key: &str) -> Result<()> {
        *self.key.lock().unwrap() = Some(key.to_owned());
        Ok(())
    }
    fn unsure(&self, _: u32) -> Result<Vec<AcoustRow>> {
        Ok(self.unsure.lock().unwrap().clone())
    }
    fn accept(&self, file_id: Id) -> Result<bool> {
        let mut l = self.unsure.lock().unwrap();
        let n = l.len();
        l.retain(|r| r.file_id != file_id);
        Ok(l.len() < n)
    }
}

#[tokio::test]
async fn status_key_list_and_accept() {
    let fake = Arc::new(Fake::default());
    let file = Id::from_bytes([7; 16]);
    fake.unsure.lock().unwrap().push(AcoustRow {
        file_id: file,
        item_id: Id::from_bytes([8; 16]),
        state: AcoustState::Unsure,
        candidate: Some(AcoustCandidate {
            score: 0.7,
            recording_id: "b1a9c0e9-d987-4042-ae91-78d6a3267d69".into(),
            release_id: None,
            title: "Song".into(),
            artist: "Band".into(),
            album: None,
        }),
        checked_at: 1,
        file_name: "x.mp3".into(),
    });
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::clone(&fake) as Arc<dyn AcoustAdmin>));
    let root = w.login("root").await;
    let bob = w.login("bob").await;

    // Only administrators.
    for (m, p) in [
        (Method::GET, "/admin/music/acoustid".to_owned()),
        (Method::GET, "/admin/music/acoustid/unsure".to_owned()),
        (
            Method::POST,
            format!("/admin/music/acoustid/unsure/{file}/accept"),
        ),
    ] {
        let r = w.send(get(&p).method(m).token(&bob)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{p}");
    }
    let put = |t: &str, key: &str| {
        get("/admin/music/acoustid/key")
            .method(Method::PUT)
            .token(t)
            .json(json!({ "key": key }))
    };
    assert_eq!(
        w.send(put(&bob, "abcd1234")).await.status,
        StatusCode::FORBIDDEN
    );

    // Status without a key.
    let r = w.send(get("/admin/music/acoustid").token(&root)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["keySet"], false);
    assert_eq!(r.json()["matched"], 3);
    assert_eq!(r.json()["unsure"], 1);

    // A bad key is refused, a good one stored trimmed and never shown.
    for bad in ["", "ab", "two words", "x=1&y"] {
        assert_eq!(
            w.send(put(&root, bad)).await.status,
            StatusCode::BAD_REQUEST,
            "{bad:?}"
        );
    }
    assert!(fake.key.lock().unwrap().is_none());
    let r = w.send(put(&root, "  secretKey99 ")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(fake.key.lock().unwrap().as_deref(), Some("secretKey99"));
    let r = w.send(get("/admin/music/acoustid").token(&root)).await;
    assert_eq!(r.json()["keySet"], true);
    assert!(!String::from_utf8_lossy(&r.body).contains("secretKey99"));

    // The uncertain list and the accept.
    let r = w
        .send(get("/admin/music/acoustid/unsure").token(&root))
        .await;
    let items = r.json()["items"].clone();
    assert_eq!(items[0]["title"], "Song");
    assert_eq!(items[0]["fileId"], file.to_string());
    let acc = |id: &str| {
        get(&format!("/admin/music/acoustid/unsure/{id}/accept"))
            .method(Method::POST)
            .token(&root)
    };
    assert_eq!(w.send(acc("not-an-id")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.send(acc(&file.to_string())).await.status, StatusCode::OK);
    assert_eq!(
        w.send(acc(&file.to_string())).await.status,
        StatusCode::NOT_FOUND
    );
    let r = w
        .send(get("/admin/music/acoustid/unsure").token(&root))
        .await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn without_a_host_the_routes_are_not_found() {
    let w = world();
    let root = w.login("root").await;
    let r = w.send(get("/admin/music/acoustid").token(&root)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
