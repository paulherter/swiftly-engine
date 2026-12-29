//! HOOK-1: the admin routes of notification targets: admin only, the address goes in and only a
//! mask comes out, validation answers 400, test sends one message.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_domain::Id;
use engine_notify::memory::MemoryRepo;
use engine_notify::{ItemBrief, Lookup, Notify, NotifyConfig, RequestBrief, Schedule, ServerFacts};
use engine_requests::crypto::Seal;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::common::{get, world};

struct NoLookup;
impl Lookup for NoLookup {
    fn item(&self, _: Id) -> Option<ItemBrief> {
        None
    }
    fn request(&self, _: Id) -> Option<RequestBrief> {
        None
    }
}

fn service() -> Notify {
    Notify::new(NotifyConfig {
        repo: Arc::new(MemoryRepo::default()),
        seal: Seal::new(b"k"),
        lookup: Arc::new(NoLookup),
        clock: Arc::new(|| 1_000),
        server: ServerFacts {
            name: "Swiftly".into(),
            version: "0".into(),
        },
        schedule: Schedule::default(),
    })
}

/// A server that answers every request with 200 and counts them.
async fn sink() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook-token-abcdef", l.local_addr().unwrap());
    let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n2 = Arc::clone(&n);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let n3 = Arc::clone(&n2);
            tokio::spawn(async move {
                let mut b = [0u8; 8192];
                let _ = s.read(&mut b).await;
                n3.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            });
        }
    });
    (url, n)
}

#[tokio::test]
async fn targets_are_managed_by_administrators_only_and_the_address_stays_secret() {
    let mut w = world();
    w.app = w.app.clone().layer(Extension(service()));
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    let (url, hits) = sink().await;

    let body = json!({"name": "Phone", "kind": "webhook", "url": url, "events": ["item_added", "server_health"]});
    let r = w
        .send(
            get("/admin/notifications")
                .method(Method::POST)
                .json(body.clone())
                .token(&bob),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get("/admin/notifications")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = w
        .send(
            get("/admin/notifications")
                .method(Method::POST)
                .json(body)
                .token(&root),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let id = r.json()["id"].as_str().unwrap().to_owned();
    assert!(!String::from_utf8_lossy(&r.body).contains("hook-token"));
    assert!(
        r.json()["urlMasked"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );

    let l = w.send(get("/admin/notifications").token(&root)).await;
    assert_eq!(l.status, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&l.body).contains("hook-token"));
    assert_eq!(l.json()["targets"].as_array().unwrap().len(), 1);
    assert!(l.json()["events"].as_array().unwrap().len() >= 8);
    assert_eq!(l.json()["kinds"], json!(["webhook"]));

    let p = w
        .send(
            get(&format!("/admin/notifications/{id}"))
                .method(Method::PATCH)
                .json(json!({"enabled": false, "language": "de"}))
                .token(&root),
        )
        .await;
    assert_eq!(p.status, StatusCode::OK);
    assert_eq!(p.json()["enabled"], false);
    assert_eq!(p.json()["language"], "de");
    assert_eq!(p.json()["events"], json!(["item_added", "server_health"]));

    let t = w
        .send(
            get(&format!("/admin/notifications/{id}/test"))
                .method(Method::POST)
                .token(&root),
        )
        .await;
    assert_eq!(t.status, StatusCode::OK);
    assert_eq!(t.json()["ok"], true);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);

    let bad = w
        .send(
            get("/admin/notifications")
                .method(Method::POST)
                .json(json!({"name": "x", "kind": "webhook", "url": "http://169.254.169.254/", "events": ["item_added"]}))
                .token(&root),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let d = w
        .send(
            get(&format!("/admin/notifications/{id}"))
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(d.status, StatusCode::OK);
    let d = w
        .send(
            get(&format!("/admin/notifications/{id}"))
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(d.status, StatusCode::NOT_FOUND);
}
