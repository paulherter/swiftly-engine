//! `/home` and `/user-data/{id}` over HTTP.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_api_swiftly::{HealthBoard, NoScan, ServerInfo, V1State};
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::{Id, NewUser, Policy, UserRepo};
use engine_testkit::FakeRepos;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn app() -> Router {
    let repos = FakeRepos::new();
    UserRepo::create(
        &repos,
        NewUser {
            name: "alice".into(),
            password_hash: Some(engine_auth::hash_password("secret-pass").unwrap()),
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let core = Core::new(
        Repos::from_one(repos),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "Test".into(),
            quick_connect_enabled: false,
        },
    );
    engine_api_swiftly::router(V1State {
        core,
        health: HealthBoard::default(),
        scan: Arc::new(NoScan),
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: None,
        setup_token_file: None,
    })
}

async fn call(
    app: &Router,
    m: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(m).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn token(app: &Router) -> String {
    let (st, v) = call(
        app,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": "alice", "password": "secret-pass", "deviceId": "d1"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    v["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn routes_are_registered_and_need_a_token() {
    let table = engine_api_swiftly::route_table();
    assert!(
        table
            .iter()
            .any(|(p, m)| *p == "/home" && m.contains(&"GET"))
    );
    assert!(
        table
            .iter()
            .any(|(p, m)| *p == "/user-data/{id}" && m.contains(&"PATCH") && m.contains(&"GET"))
    );
    let app = app();
    let id = Id::from_bytes([1; 16]);
    for (m, uri) in [
        (Method::GET, "/home".to_owned()),
        (Method::GET, format!("/user-data/{id}")),
        (Method::PATCH, format!("/user-data/{id}")),
    ] {
        let (st, _) = call(&app, m, &uri, None, Some(json!({}))).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn user_data_of_an_unknown_or_hidden_item_is_404() {
    let app = app();
    let t = token(&app).await;
    let id = Id::from_bytes([9; 16]);
    let (st, _) = call(
        &app,
        Method::GET,
        &format!("/user-data/{id}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        &app,
        Method::PATCH,
        &format!("/user-data/{id}"),
        Some(&t),
        Some(json!({"played": true})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_negative_position_is_a_400() {
    let app = app();
    let t = token(&app).await;
    let id = Id::from_bytes([9; 16]);
    let (st, v) = call(
        &app,
        Method::PATCH,
        &format!("/user-data/{id}"),
        Some(&t),
        Some(json!({"positionMs": -5})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "invalid_request");
    let (st, _) = call(
        &app,
        Method::PATCH,
        &format!("/user-data/{id}"),
        Some(&t),
        Some(json!({"nope": 1})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn home_clamps_the_limit() {
    let app = app();
    let t = token(&app).await;
    for q in ["limit=0", "limit=100000", "limit=5"] {
        let (st, v) = call(&app, Method::GET, &format!("/home?{q}"), Some(&t), None).await;
        assert_eq!(st, StatusCode::OK, "{q}");
        assert!(
            v["continueWatching"].is_array() && v["nextUp"].is_array() && v["latest"].is_array()
        );
    }
}
