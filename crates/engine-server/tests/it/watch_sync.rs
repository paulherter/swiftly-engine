//! Simkl's settings over the API, and the row "Because you watched ..." of the start page.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::meta::{MetaPatch, MetaRepo};
use engine_domain::{Id, ItemKind, LibraryKind};
use serde_json::{Value, json};

use super::livetv::call;
use super::notice_push::ok;
use super::notice_rights::{Lab, lab};

fn genres(lab: &Lab, item: Id, of: &[&str], rating: &str) {
    let patch = MetaPatch {
        genres: Some(of.iter().map(|g| (*g).to_owned()).collect()),
        official_rating: Some(rating.to_owned()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(lab.app.store().unwrap(), item, patch, 1).unwrap();
}

async fn home(lab: &Lab) -> Value {
    ok(&lab.app, Method::GET, "/home", &lab.session, None).await
}

#[tokio::test]
async fn only_the_administrator_sets_simkl_up_and_nobody_reads_a_token() {
    let lab = lab().await;
    let body = json!({"simklClientId": "client-1"});
    let uri = "/swiftly/v1/admin/watch-sync";
    let kid = Some(lab.session.as_str());
    let (st, _) = call(&lab.app.router, Method::PUT, uri, kid, Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&lab.app.router, Method::GET, uri, kid, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let mine = |v: Value| v["services"][0].clone();
    let v = mine(ok(&lab.app, Method::GET, "/me/watch-sync", &lab.session, None).await);
    assert_eq!(
        (&v["available"], &v["state"]),
        (&json!(false), &json!("unlinked"))
    );
    ok(
        &lab.app,
        Method::PUT,
        "/admin/watch-sync",
        &lab.admin,
        Some(body),
    )
    .await;
    let v = mine(ok(&lab.app, Method::GET, "/me/watch-sync", &lab.session, None).await);
    assert_eq!(v["available"], true);
    assert_eq!(v["code"], Value::Null);
}

#[tokio::test]
async fn because_you_watched_needs_enough_like_it_and_keeps_to_what_the_person_may_see() {
    let lab = lab().await;
    let films = lab.library("films", LibraryKind::Movies);
    let (crime, both) = (["Krimi"], ["Krimi", "Thriller"]);
    let title = |n: u8, name: &str, of: &[&str], rating: &str| {
        let id = lab.title(films, ItemKind::Movie, name, None, n);
        genres(&lab, id, of, rating);
        id
    };
    let seen = title(1, "Der Hafen", &both, "FSK-12");
    for n in 2..6 {
        title(n, &format!("Film {n}"), &both, "FSK-12");
    }
    title(20, "Nur ein Krimi", &crime, "FSK-12");
    assert!(home(&lab).await.get("because").is_none(), "nothing watched");

    async fn watch(lab: &Lab, token: &str, id: Id) {
        let (uri, body) = (format!("/user-data/{id}"), json!({"played": true}));
        ok(&lab.app, Method::PATCH, &uri, token, Some(body)).await;
    }
    watch(&lab, &lab.session, seen).await;
    assert!(
        home(&lab).await.get("because").is_none(),
        "four are too few"
    );

    let last = title(6, "Film 6", &both, "FSK-12");
    title(7, "Film fuer Grosse", &both, "FSK-18");
    // Another person's watching shows nowhere.
    watch(&lab, &lab.admin, last).await;
    lab.policy(|p| p.parental_rating = Some("12".into()));
    watch(&lab, &lab.session, seen).await;
    let b = home(&lab).await["because"].clone();
    assert_eq!(b["title"], "Der Hafen");
    let mut names: Vec<&str> = b["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Film 2", "Film 3", "Film 4", "Film 5", "Film 6"]);

    // One of them watched: too few are left, and the new one counts the same.
    watch(&lab, &lab.session, last).await;
    assert!(home(&lab).await.get("because").is_none());
}
