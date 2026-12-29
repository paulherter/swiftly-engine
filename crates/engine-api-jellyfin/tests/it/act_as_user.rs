//! An administrator naming another user in `/Users/{id}/...` acts AS that user: the answers and
//! the writes use that user's data, library access and parental rules (Jellyfin does the same;
//! Seerr and other tools rely on it). Everyone else naming another user gets 403.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{World, get, world};
use engine_domain::{FileRepo, Id, ItemRepo, NewUser, Policy, UserRepo};

const OLD: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";

fn add_user(w: &World, name: &str, policy: Policy) -> Id {
    let pw = engine_auth::hash_password("secret-pass").unwrap();
    UserRepo::create(
        &w.repos,
        NewUser {
            name: name.into(),
            password_hash: Some(pw),
            policy,
            now: 1,
        },
    )
    .unwrap()
    .id
}

fn admin(w: &World) -> Id {
    add_user(
        w,
        "root",
        Policy {
            is_administrator: true,
            ..Policy::default()
        },
    )
}

/// Gives the file a 40 min probe: a 100 s fixture would count as played at once (Jellyfin: items
/// under 5 min never resume).
fn long_enough(w: &World, item: Id) {
    let file = ItemRepo::by_id(&w.repos, item).unwrap().unwrap().files[0].id;
    let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    i.duration_ms = Some(40 * 60_000);
    FileRepo::set_probe(&w.repos, file, i).unwrap();
}

async fn played_of(w: &World, tok: &str, path: &str) -> Option<bool> {
    let r = w.send(get(path).token(tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}");
    r.json()["UserData"]["Played"].as_bool()
}

#[tokio::test]
async fn admin_reads_and_writes_the_named_users_data() {
    let w = world();
    admin(&w);
    let (alice, movie) = (w.alice, w.movie);
    let ta = w.login("alice").await;
    let tr = w.login("root").await;

    // alice marks the movie played and reports progress on episode 1
    let r = w
        .send(
            get(&format!("/UserPlayedItems/{movie}"))
                .method(Method::POST)
                .token(&ta),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    long_enough(&w, w.ep1);
    let r = w
        .send(
            get("/Sessions/Playing/Progress")
                .method(Method::POST)
                .token(&ta)
                .json(
                    serde_json::json!({"ItemId": w.ep1.to_string(), "PositionTicks": 3_000_000_000i64,
                    "IsPaused": false, "PlayMethod": "DirectPlay", "CanSeek": true}),
                ),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);

    // root, naming alice in the path, sees alice's data; root's own view stays untouched
    let by_path = format!("/Users/{alice}/Items/{movie}");
    assert_eq!(played_of(&w, &tr, &by_path).await, Some(true));
    assert_eq!(
        played_of(&w, &tr, &format!("/Items/{movie}")).await,
        Some(false)
    );
    let r = w
        .send(get(&format!("/Users/{alice}/Items/Resume")).token(&tr))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let items = r.json()["Items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["Id"], w.ep1.to_string());
    assert_eq!(
        items[0]["UserData"]["PlaybackPositionTicks"],
        3_000_000_000i64
    );
    let r = w.send(get("/UserItems/Resume").token(&tr)).await;
    assert!(r.json()["Items"].as_array().unwrap().is_empty());
    // the list route carries the same user data
    let r = w
        .send(
            get(&format!(
                "/Users/{alice}/Items?Recursive=true&Filters=IsPlayed"
            ))
            .token(&tr),
        )
        .await;
    assert!(String::from_utf8_lossy(&r.body).contains(&movie.to_string()));

    // a write on behalf of alice lands on alice, not on root
    let r = w
        .send(
            get(&format!("/Users/{alice}/PlayedItems/{}", w.ep2))
                .method(Method::POST)
                .token(&tr),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        played_of(&w, &ta, &format!("/Items/{}", w.ep2)).await,
        Some(true)
    );
    assert_eq!(
        played_of(&w, &tr, &format!("/Items/{}", w.ep2)).await,
        Some(false)
    );
}

#[tokio::test]
async fn non_admin_naming_another_user_is_forbidden() {
    let w = world();
    let tb = w.login("bob").await;
    for (m, p) in [
        ("GET", format!("/Users/{}/Items", w.alice)),
        ("GET", format!("/Users/{}/Items/Resume", w.alice)),
        ("GET", format!("/Items?userId={}", w.alice)),
        (
            "POST",
            format!("/Users/{}/PlayedItems/{}", w.alice, w.movie),
        ),
        (
            "POST",
            format!("/UserPlayedItems/{}?userId={}", w.movie, w.alice),
        ),
    ] {
        let r = w
            .send(
                get(&p)
                    .method(Method::from_bytes(m.as_bytes()).unwrap())
                    .token(&tb),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p}");
    }
}

#[tokio::test]
async fn admin_acting_as_a_restricted_user_sees_only_what_that_user_may() {
    let w = world();
    admin(&w);
    // a child: parental limit PG
    w.repos.set_official_rating(w.movie, Some("PG")).unwrap();
    w.repos
        .set_official_rating(w.secret_movie, Some("R"))
        .unwrap();
    let kid = add_user(
        &w,
        "kid",
        Policy {
            parental_rating: Some("PG".into()),
            ..Policy::default()
        },
    );
    let tr = w.login("root").await;
    let secret = w.secret_movie.to_string();

    // control: root sees the private library's movie
    let r = w.send(get("/Items?Recursive=true").token(&tr)).await;
    assert!(String::from_utf8_lossy(&r.body).contains(&secret));

    // bob only has Movies (no Private library); kid has a rating limit
    for user in [w.bob, kid] {
        for p in [
            format!("/Users/{user}/Items?Recursive=true"),
            format!("/Items?userId={user}&Recursive=true"),
            format!("/Users/{user}/Items/Latest"),
            format!("/Users/{user}/Views"),
        ] {
            let r = w.send(get(&p).token(&tr)).await;
            assert_eq!(r.status, StatusCode::OK, "{p}");
            let body = String::from_utf8_lossy(&r.body).to_string();
            assert!(!body.contains(&secret), "{p} leaks the hidden movie");
        }
        let r = w
            .send(get(&format!("/Users/{user}/Items/{secret}")).token(&tr))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "hidden item for {user}");
    }
    // the visible movie is still there for the kid
    let r = w
        .send(get(&format!("/Users/{kid}/Items?Recursive=true")).token(&tr))
        .await;
    assert!(String::from_utf8_lossy(&r.body).contains(&w.movie.to_string()));
    // root's own token still sees everything afterwards (the swap is per request)
    let r = w.send(get("/Items?Recursive=true").token(&tr)).await;
    assert!(String::from_utf8_lossy(&r.body).contains(&secret));
}

#[tokio::test]
async fn admin_naming_a_user_by_old_id_acts_as_that_user() {
    let w = world();
    admin(&w);
    let old = Id::from_hex(OLD).unwrap();
    assert!(engine_domain::UserRepo::add_alias(&w.repos, w.alice, old, "jellyfin", 1).unwrap());
    let ta = w.login("alice").await;
    let tr = w.login("root").await;
    let r = w
        .send(
            get(&format!("/UserPlayedItems/{}", w.movie))
                .method(Method::POST)
                .token(&ta),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        played_of(&w, &tr, &format!("/Users/{OLD}/Items/{}", w.movie)).await,
        Some(true)
    );
    let _ = ItemRepo::by_id(&w.repos, w.movie);
}
