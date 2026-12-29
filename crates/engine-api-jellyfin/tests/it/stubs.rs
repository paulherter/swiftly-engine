//! Shapes of the COMPAT-1 stub routes (Jellyfin DTO field names the clients read).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};

#[tokio::test]
async fn stub_routes_answer_with_jellyfin_shapes() {
    let w = world();
    // `/Devices/Options` is administrators-only (Jellyfin `RequiresElevation`).
    crate::rights::set(&w, w.alice, |p| p.is_administrator = true);
    let t = w.login("alice").await;
    let j = |p: &str| {
        let w = &w;
        let t = t.clone();
        let p = p.to_owned();
        async move { w.send(get(&p).token(&t)).await }
    };
    let c = j("/Localization/Cultures").await.json();
    assert_eq!(c[0]["TwoLetterISOLanguageName"], "en");
    assert!(c[0]["ThreeLetterISOLanguageNames"].is_array());
    let n = j("/Localization/Countries").await.json();
    assert!(
        n[0]["TwoLetterISORegionName"].is_string() && n[0]["ThreeLetterISORegionName"].is_string()
    );
    let r = j("/Localization/ParentalRatings").await.json();
    assert!(r[0]["Name"].is_string() && r[0]["Value"].is_number());
    assert!(j("/Localization/Options").await.json()[0]["Value"].is_string());
    assert_eq!(j("/Packages").await.json(), serde_json::json!([]));
    assert_eq!(j("/Packages/Nope").await.status, StatusCode::NOT_FOUND);
    let o = j("/Devices/Options?id=x").await.json();
    assert!(o.get("CustomName").is_some());
    let plain = w.login("bob").await;
    let r = w.send(get("/Devices/Options?id=x").token(&plain)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let a = j(&format!("/Items/{}/AdditionalParts", w.movie))
        .await
        .json();
    assert_eq!(a["TotalRecordCount"], 0);
    // an item the person cannot see is 404, not an empty list
    let bob = w.login("bob").await;
    let r = w
        .send(get(&format!("/Items/{}/AdditionalParts", w.secret_movie)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // the client log upload is accepted and names a file
    let r = w
        .send(
            get("/ClientLog/Document")
                .method(Method::POST)
                .token(&t)
                .header("content-type", "text/plain")
                .json(serde_json::json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["FileName"].is_string());
    // sign-in is needed
    let anon = common::Req {
        headers: vec![],
        ..get("/Localization/Cultures")
    };
    assert_eq!(w.send(anon).await.status, StatusCode::UNAUTHORIZED);
}
