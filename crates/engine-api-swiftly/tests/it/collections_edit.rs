//! COLL-1: a movie names its collections on the detail call; administrators create, rename, fill,
//! empty and delete collections; everybody else gets 403.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use engine_testkit::FakeCollections;
use serde_json::json;

use crate::common::*;

fn post(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::POST).token(token).json(body)
}

#[tokio::test]
async fn admins_edit_collections_and_the_detail_names_them() {
    let meta = Arc::new(FakeCollections::default());
    let w = world_meta(Arc::clone(&meta) as Arc<dyn engine_domain::MetaRepo>);
    meta.attach(w.repos.clone());
    let ids = w.add_movies(&["Alpha".into(), "Beta".into()]);
    let root = w.login("root").await;
    let bob = w.login("bob").await;

    // Create with one member; the detail call names the box set.
    let r = w
        .send(post(
            "/admin/collections",
            &root,
            json!({"name": "  Blender Set ", "itemIds": [ids[0]]}),
        ))
        .await;
    assert_eq!(
        r.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let col = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .send(get(&format!("/items/{}", ids[0])).token(&root))
        .await;
    let j = r.json();
    assert_eq!(j["collections"][0]["id"], col.as_str());
    assert_eq!(j["collections"][0]["title"], "Blender Set");
    // A title in no collection has no field at all.
    let j = w
        .send(get(&format!("/items/{}", ids[1])).token(&root))
        .await
        .json();
    assert!(j.get("collections").is_none());

    // Add (already-present counts 0), list through the existing members call, remove.
    let r = w
        .send(post(
            &format!("/admin/collections/{col}/items"),
            &root,
            json!({"itemIds": [ids[0], ids[1]]}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["added"], 1);
    let j = w
        .send(get(&format!("/items?collection={col}")).token(&root))
        .await
        .json();
    assert_eq!(j["items"].as_array().unwrap().len(), 2);
    let r = w
        .send(post(
            &format!("/admin/collections/{col}/items/remove"),
            &root,
            json!({"itemIds": [ids[0]]}),
        ))
        .await;
    assert_eq!(r.json()["removed"], 1);
    let j = w
        .send(get(&format!("/items?collection={col}")).token(&root))
        .await
        .json();
    assert_eq!(j["items"].as_array().unwrap().len(), 1);

    // Rename.
    let r = w
        .send(
            get(&format!("/admin/collections/{col}"))
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"name": "Renamed"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let j = w
        .send(get(&format!("/items/{}", ids[1])).token(&root))
        .await
        .json();
    assert_eq!(j["collections"][0]["title"], "Renamed");

    // Bad input: empty name, a collection as member, an unknown id.
    let r = w
        .send(post("/admin/collections", &root, json!({"name": " "})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(post(
            &format!("/admin/collections/{col}/items"),
            &root,
            json!({"itemIds": [col]}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(post(
            &format!("/admin/collections/{col}/items"),
            &root,
            json!({"itemIds": ["00000000000000000000000000000001"]}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Not an administrator: every call is 403, nothing changes.
    for (m, uri, body) in [
        (
            Method::POST,
            "/admin/collections".to_owned(),
            json!({"name": "x"}),
        ),
        (
            Method::PATCH,
            format!("/admin/collections/{col}"),
            json!({"name": "x"}),
        ),
        (
            Method::POST,
            format!("/admin/collections/{col}/items"),
            json!({"itemIds": [ids[0]]}),
        ),
        (
            Method::POST,
            format!("/admin/collections/{col}/items/remove"),
            json!({"itemIds": [ids[1]]}),
        ),
    ] {
        let r = w.send(get(&uri).method(m).token(&bob).json(body)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
    let r = w
        .send(
            get(&format!("/admin/collections/{col}"))
                .method(Method::DELETE)
                .token(&bob),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let j = w
        .send(get(&format!("/items?collection={col}")).token(&root))
        .await
        .json();
    assert_eq!(j["items"].as_array().unwrap().len(), 1);

    // Delete.
    let r = w
        .send(
            get(&format!("/admin/collections/{col}"))
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let j = w
        .send(get(&format!("/items/{}", ids[1])).token(&root))
        .await
        .json();
    assert!(j.get("collections").is_none());
}
