//! Trailers on the net in the item detail of both APIs, and in a Jellyfin list that asks for them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use axum::body::Body;
use axum::http::Request;
use engine_domain::*;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

/// Every film and series has the same two trailers and a value that is no YouTube key.
struct Trailers;

impl MetaRepo for Trailers {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, _: Id, kind: &str) -> Result<Vec<String>> {
        Ok(match kind {
            "trailer" => vec![
                "trailer_de1\tde\tTrailer Deutsch".into(),
                "../../evil\tde\tNo key".into(),
                "trailer_en1\t\t".into(),
            ],
            _ => vec![],
        })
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

async fn jf(w: &World, token: &str, uri: &str) -> Value {
    let req = Request::builder()
        .uri(uri)
        .header("x-emby-token", token)
        .body(Body::empty())
        .unwrap();
    let res = engine_api_jellyfin::router(w.core.clone())
        .oneshot(req)
        .await
        .unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn net_trailers_show_in_the_detail_and_in_lists_that_ask() {
    let w = world_meta(Arc::new(Trailers));
    let t = w.login("alice").await;
    let want = json!([
        {"Url": "https://www.youtube.com/watch?v=trailer_de1", "Name": "Trailer Deutsch"},
        {"Url": "https://www.youtube.com/watch?v=trailer_en1"},
    ]);
    let d = jf(&w, &t, &format!("/Users/{}/Items/{}", w.alice, w.movie)).await;
    assert_eq!(d["RemoteTrailers"], want);
    let list = |fields: &str| format!("/Items?Ids={}&Recursive=true&Fields={fields}", w.movie);
    let with = jf(&w, &t, &list("RemoteTrailers")).await;
    assert_eq!(with["Items"][0]["RemoteTrailers"], want, "{with}");
    let without = jf(&w, &t, &list("Genres")).await;
    assert!(without["Items"][0].get("RemoteTrailers").is_none());

    let v1 = w.send(get(&format!("/items/{}", w.movie)).token(&t)).await;
    assert_eq!(
        v1.json()["remoteTrailers"],
        json!([
            {"url": "https://www.youtube.com/watch?v=trailer_de1", "name": "Trailer Deutsch", "language": "de"},
            {"url": "https://www.youtube.com/watch?v=trailer_en1"},
        ])
    );
}
