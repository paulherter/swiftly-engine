//! A PIN session of an administrator is never an administrator session (SEC-15), also on the
//! routes the API guards itself (`admin_only`): scans, tasks, config, activity log, identify.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_auth::hash_password;
use engine_domain::*;
use serde_json::json;

const OTHER_DEVICE: &str =
    r#"MediaBrowser Client="Other", Device="Tablet", DeviceId="dev-2", Version="1""#;

async fn pin_admin_token(w: &World) -> String {
    let admin_id = UserRepo::create(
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
    .unwrap()
    .id;
    let admin = w.login("admin").await;
    let r = w
        .send(
            get(&format!("/Users/{admin_id}/EasyPassword"))
                .method(Method::POST)
                .token(&admin)
                .json(json!({"NewPw": "4711", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let login = Req {
        headers: vec![("authorization", OTHER_DEVICE.into())],
        ..get("/Users/AuthenticateByName")
    }
    .method(Method::POST)
    .json(json!({"Username": "admin", "Pw": "4711"}))
    .peer("192.168.1.5");
    let res = w.send(login).await;
    assert_eq!(res.status, StatusCode::OK);
    res.json()["AccessToken"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_pin_admin_session_gets_403_on_api_guarded_admin_routes() {
    let w = world();
    let pin = pin_admin_token(&w).await;
    for (m, uri) in [
        (Method::POST, "/Library/Refresh"),
        (Method::GET, "/ScheduledTasks"),
        (Method::GET, "/System/ActivityLog/Entries"),
        (Method::GET, "/Library/VirtualFolders"),
    ] {
        let r = w.send(get(uri).method(m.clone()).token(&pin)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri}");
    }
    // its own library views are fine
    let r = w.send(get("/UserViews").token(&pin)).await;
    assert_eq!(r.status, StatusCode::OK);
}

/// The answers say what the session may do: apps show their server pages by this field.
#[tokio::test]
async fn a_pin_admin_session_is_not_told_that_it_is_an_administrator() {
    let w = world();
    let pin = pin_admin_token(&w).await;
    let me = w.send(get("/Users/Me").token(&pin)).await.json();
    assert_eq!(me["Policy"]["IsAdministrator"], false);
    assert_eq!(me["Policy"]["EnableLiveTvManagement"], false);
    let id = me["Id"].as_str().unwrap().to_owned();
    let own = w
        .send(get(&format!("/Users/{id}")).token(&pin))
        .await
        .json();
    assert_eq!(own["Policy"]["IsAdministrator"], false);
    // The list is the own account, as for everybody who is no administrator.
    let r = w.send(get("/Users").token(&pin)).await;
    assert_eq!(r.status, StatusCode::OK);
    let list = r.json();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["Policy"]["IsAdministrator"], false);
    // The same account with its password still is one.
    let pw = w.login("admin").await;
    let me = w.send(get("/Users/Me").token(&pw)).await.json();
    assert_eq!(me["Policy"]["IsAdministrator"], true);
}
