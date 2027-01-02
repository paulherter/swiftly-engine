//! Parental controls on the Swiftly v1 API: every rule (age limit, unrated kinds, blocked and
//! allowed tags, schedules, Live TV right) holds on every route that lists, searches or plays
//! items. A hidden item never shows in a list, search, the home rows or the sync feed, and asked
//! for by id it is 404. Add a new items-returning route to the tables when it is built.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{World, get, world};
use engine_domain::{Id, Policy, UnratedItem, UserItemData, UserItemDataRepo};
use serde_json::json;

const LISTS: &[&str] = &[
    "/items?recursive=true&limit=500",
    "/items?kind=movie&recursive=true",
    "/items?kind=series,season,episode&recursive=true",
    "/items?search=secret&recursive=true",
    "/items?search=pilot&recursive=true",
    "/items?search=second&recursive=true",
    "/items?favorite=true",
    "/items?libraryId={private}&recursive=true",
    "/items?parentId={series}&recursive=true",
    "/items?parentId={season}",
    "/items/latest",
    "/items/letters?recursive=true",
    "/search?q=secret",
    "/search?q=pilot",
    "/search?q=second",
    "/search?q=s",
    "/home",
    "/sync",
    "/libraries",
    "/items/{movie}/similar",
    "/items/{series}/next",
];

const DETAILS: &[&str] = &[
    "/items/{h}",
    "/items/{h}/people",
    "/items/{h}/similar",
    "/items/{h}/next",
    "/items/{h}/extras",
    "/items/{h}/photo",
];

fn fill(w: &World, t: &str, h: Id) -> String {
    t.replace("{h}", &h.to_string())
        .replace("{movie}", &w.movie.to_string())
        .replace("{series}", &w.series.to_string())
        .replace("{season}", &w.season1.to_string())
        .replace("{private}", &w.lib_private.to_string())
}

async fn set_policy(w: &World, user: Id, f: impl FnOnce(&mut Policy)) {
    let root = w.session(&w.login("root").await);
    let mut p = w.core.user(&root, user).unwrap().policy;
    f(&mut p);
    w.core.set_policy(&root, user, p).unwrap();
}

/// Favourites, progress and played flags on every hidden item: it was allowed earlier, then the
/// rule came. Lists that read user data must still not show them.
fn seed(w: &World, user: Id) {
    for key in [
        "movie:2",
        "series:1",
        "series:1:s1",
        "series:1:s1e1",
        "series:1:s1e2",
    ] {
        let mut d = UserItemData::new(user, key, 1);
        d.is_favorite = true;
        d.played = key.ends_with("e1");
        d.position_ms = 5_000;
        d.play_count = 1;
        d.last_played_at = Some(1_700_000_000_000);
        UserItemDataRepo::set(&w.repos, d).unwrap();
    }
}

/// Alice follows the rule: the movie stays, the secret movie and the whole series are gone.
async fn check(w: &World, rule: &str) {
    let tok = w.login("alice").await;
    let hidden = [w.secret_movie, w.series, w.season1, w.ep1, w.ep2];
    let r = w
        .send(get(&format!("/items/{}", w.movie)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{rule}: the visible movie");
    let mut problems = Vec::new();
    for tpl in LISTS {
        let r = w.send(get(&fill(w, tpl, w.secret_movie)).token(&tok)).await;
        let body = String::from_utf8_lossy(&r.body).to_string();
        if r.status.is_server_error() {
            problems.push(format!("{rule}: GET {tpl} -> {}", r.status));
        }
        for h in &hidden {
            if body.contains(&h.to_string()) {
                problems.push(format!("{rule}: GET {tpl} leaks {h}"));
            }
        }
        for title in ["\"Secret\"", "\"Pilot\"", "\"Second\"", "\"Show\""] {
            if body.contains(title) {
                problems.push(format!("{rule}: GET {tpl} leaks {title}"));
            }
        }
    }
    for h in hidden {
        for tpl in DETAILS {
            let r = w.send(get(&fill(w, tpl, h)).token(&tok)).await;
            if r.status != StatusCode::NOT_FOUND {
                problems.push(format!("{rule}: GET {tpl} (hidden {h}) -> {}", r.status));
            }
        }
        let r = w
            .send(get("/playback/plan").method(Method::POST).token(&tok).json(
                json!({"itemId": h.to_string(), "capabilities": {
                    "containers": ["matroska"], "videoCodecs": ["h264"],
                    "audioCodecs": ["aac"], "subtitles": [], "maxHeight": 1080
                }}),
            ))
            .await;
        if r.status != StatusCode::NOT_FOUND {
            problems.push(format!("{rule}: POST /playback/plan {h} -> {}", r.status));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The control: before the rule, the same table finds the items (so a pass means something).
async fn control(w: &World) {
    let tok = w.login("alice").await;
    let r = w
        .send(get("/items?recursive=true&limit=500").token(&tok))
        .await;
    let body = String::from_utf8_lossy(&r.body).to_string();
    assert!(body.contains(&w.secret_movie.to_string()) && body.contains(&w.ep1.to_string()));
}

#[tokio::test]
async fn age_limit_holds_everywhere() {
    let w = world();
    control(&w).await;
    w.repos.set_official_rating(w.movie, Some("FSK 6")).unwrap();
    for id in [w.secret_movie, w.series, w.season1, w.ep1, w.ep2] {
        w.repos.set_official_rating(id, Some("FSK 16")).unwrap();
    }
    seed(&w, w.alice);
    set_policy(&w, w.alice, |p| p.parental_rating = Some("12".into())).await;
    check(&w, "age limit").await;
}

#[tokio::test]
async fn unrated_kinds_hold_everywhere() {
    let w = world();
    control(&w).await;
    w.repos.set_official_rating(w.movie, Some("FSK 6")).unwrap();
    seed(&w, w.alice);
    set_policy(&w, w.alice, |p| {
        p.block_unrated_items = vec![UnratedItem::Movie, UnratedItem::Series];
    })
    .await;
    check(&w, "unrated kinds").await;
}

#[tokio::test]
async fn age_limit_alone_hides_unrated() {
    // A child with an age limit never sees a title without an age rating.
    // No `block_unrated_items` here: the limit alone hides every title without a rating (and one
    // whose rating cannot be read), series and episodes included; a rated title stays.
    let w = world();
    control(&w).await;
    w.repos.set_official_rating(w.movie, Some("FSK 6")).unwrap();
    w.repos
        .set_official_rating(w.secret_movie, Some("NR"))
        .unwrap();
    seed(&w, w.alice);
    set_policy(&w, w.alice, |p| p.parental_rating = Some("12".into())).await;
    check(&w, "age limit alone").await;
}

#[tokio::test]
async fn a_rated_series_keeps_its_unrated_episodes_under_an_age_limit() {
    let w = world();
    w.repos.set_official_rating(w.movie, Some("FSK 6")).unwrap();
    w.repos
        .set_official_rating(w.series, Some("FSK 6"))
        .unwrap();
    set_policy(&w, w.alice, |p| p.parental_rating = Some("12".into())).await;
    let tok = w.login("alice").await;
    for id in [w.series, w.ep1, w.ep2] {
        let r = w.send(get(&format!("/items/{id}")).token(&tok)).await;
        assert_eq!(r.status, StatusCode::OK, "{id} inherits the series rating");
    }
    let r = w
        .send(get(&format!("/items/{}", w.secret_movie)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_user_without_a_limit_still_sees_unrated() {
    let w = world();
    control(&w).await;
    let tok = w.login("alice").await;
    let r = w
        .send(get(&format!("/items/{}", w.secret_movie)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn blocked_tags_hold_everywhere() {
    let w = world();
    control(&w).await;
    // the series' tag reaches season and episodes
    w.repos.set_tags(w.secret_movie, &["Adult"]);
    w.repos.set_tags(w.series, &["adult"]);
    seed(&w, w.alice);
    set_policy(&w, w.alice, |p| p.blocked_tags = vec!["ADULT".into()]).await;
    check(&w, "blocked tags").await;
}

#[tokio::test]
async fn allowed_tags_hold_everywhere() {
    let w = world();
    control(&w).await;
    w.repos.set_tags(w.movie, &["Family"]);
    seed(&w, w.alice);
    set_policy(&w, w.alice, |p| p.allowed_tags = vec!["family".into()]).await;
    check(&w, "allowed tags").await;
}

#[tokio::test]
async fn schedule_refuses_login_and_playback_in_german_in_the_servers_zone() {
    let w = world();
    // The clock is Tue 2023-11-14 22:13 UTC = 23:13 in Berlin. A window to 23:00 is closed in
    // Berlin (it would still be open if the server read the clock as UTC).
    let closed =
        json!({"accessSchedules": [{"day": "Tuesday", "startMinute": 0, "endMinute": 1380}]});
    let root = w.login("root").await;
    let patch = |body: serde_json::Value| {
        get(&format!("/admin/users/{}", w.alice))
            .method(Method::PATCH)
            .token(&root)
            .json(body)
    };
    let early = w.login("alice").await;
    assert_eq!(w.send(patch(closed)).await.status, StatusCode::OK);
    let r = w
        .send(
            get("/auth/login")
                .method(Method::POST)
                .json(json!({"username": "alice", "password": "secret-pass", "deviceId": "dev-2"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let msg = r.json()["message"].as_str().unwrap().to_owned();
    assert!(msg.starts_with("Zu dieser Zeit"), "{msg}");
    // a token from before is stopped at the start of playback
    let plan = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(&early)
                .json(json!({"itemId": w.movie.to_string(), "capabilities": {
                    "containers": ["matroska"], "videoCodecs": ["h264"],
                    "audioCodecs": ["aac"], "subtitles": [], "maxHeight": 1080
                }})),
        )
        .await;
    assert_eq!(plan.status, StatusCode::FORBIDDEN);
    assert!(
        plan.json()["message"]
            .as_str()
            .unwrap()
            .starts_with("Zu dieser Zeit")
    );
    // the window to 23:30 is open at 23:13 Berlin time
    let open =
        json!({"accessSchedules": [{"day": "Tuesday", "startMinute": 0, "endMinute": 1410}]});
    assert_eq!(w.send(patch(open)).await.status, StatusCode::OK);
    assert_eq!(
        w.send(get("/items?kind=movie").token(&early)).await.status,
        StatusCode::OK
    );
    let _ = w.login_on("alice", "dev-3").await;
    // the admin page shows the zone the windows run in
    let users = w.send(get("/admin/users").token(&root)).await.json();
    assert_eq!(users["timeZone"], "Europe/Berlin");
    assert_eq!(users["timeZoneChosen"], false);
    // The first hours bring the zone of the browser along: the same window is over in Tokyo.
    let hours = json!([{"day": "Tuesday", "startMinute": 0, "endMinute": 1410}]);
    for (zone, now) in [("Asia/Tokyo", "Asia/Tokyo"), ("Mars/Olympus", "Asia/Tokyo")] {
        let body = json!({"accessSchedules": hours, "timeZone": zone});
        assert_eq!(w.send(patch(body)).await.status, StatusCode::OK);
        let users = w.send(get("/admin/users").token(&root)).await.json();
        assert_eq!(users["timeZone"], now);
        assert_eq!(users["timeZoneChosen"], true);
    }
    assert_eq!(
        w.send(get("/items?kind=movie").token(&early)).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn live_tv_right_closes_every_live_route() {
    let w = world();
    let alice = w.login("alice").await;
    let root = w.login("root").await;
    for path in ["/livetv", "/livetv/channels", "/livetv/groups"] {
        let r = w.send(get(path).token(&alice)).await;
        assert_ne!(r.status, StatusCode::FORBIDDEN, "{path} is open by default");
    }
    set_policy(&w, w.alice, |p| p.enable_live_tv_access = false).await;
    for path in ["/livetv", "/livetv/channels", "/livetv/groups"] {
        let r = w.send(get(path).token(&alice)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    // the rest of the app is untouched, and an administrator always may
    assert_eq!(
        w.send(get("/items?kind=movie").token(&alice)).await.status,
        StatusCode::OK
    );
    assert_ne!(
        w.send(get("/livetv").token(&root)).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn the_admin_patch_sets_downloads_live_tv_and_lists_tags() {
    let w = world();
    let root = w.login("root").await;
    w.repos.set_tags(w.movie, &["Kids", "Family"]);
    w.repos.set_tags(w.series, &["family"]);
    let r = w
        .send(
            get(&format!("/admin/users/{}", w.bob))
                .method(Method::PATCH)
                .token(&root)
                .json(json!({
                    "enableContentDownloading": false,
                    "enableLiveTvAccess": false,
                    "enableLiveTvManagement": true,
                    "blockUnratedItems": ["Movie", "Series"],
                })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let users = w.send(get("/admin/users").token(&root)).await.json();
    let bob = users["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "bob")
        .unwrap();
    assert_eq!(bob["enableContentDownloading"], false);
    assert_eq!(bob["enableLiveTvAccess"], false);
    assert_eq!(bob["enableLiveTvManagement"], true);
    assert_eq!(bob["blockUnratedItems"], json!(["Movie", "Series"]));
    let tags = w.send(get("/admin/tags").token(&root)).await;
    assert_eq!(tags.json()["tags"], json!(["family", "kids"]));
    let bob_tok = w.login("bob").await;
    assert_eq!(
        w.send(get("/admin/tags").token(&bob_tok)).await.status,
        StatusCode::FORBIDDEN
    );
}

/// A playlist from before the rule: it counts only what the person can still see, in the list and
/// alone, and everything is there again without the rule.
#[tokio::test]
async fn a_playlist_counts_only_what_the_rule_leaves() {
    let w = world();
    w.repos.set_tags(w.secret_movie, &["adult"]);
    let tok = w.login("alice").await;
    let made = w
        .send(
            get("/playlists")
                .method(Method::POST)
                .token(&tok)
                .json(json!({"name": "Mine", "itemIds": [w.movie, w.secret_movie]})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.json());
    let id = made.json()["id"].as_str().unwrap().to_owned();
    let counts = async || {
        let all = w.send(get("/playlists").token(&tok)).await.json();
        let row = all["playlists"].as_array().unwrap()[0].clone();
        let new = json!({"name": "Mine"});
        let renamed = w
            .send(
                get(&format!("/playlists/{id}"))
                    .method(Method::PATCH)
                    .token(&tok)
                    .json(new),
            )
            .await
            .json();
        [row["itemCount"].clone(), renamed["itemCount"].clone()]
    };
    assert_eq!(counts().await, [2, 2]);
    set_policy(&w, w.alice, |p| p.blocked_tags = vec!["adult".into()]).await;
    assert_eq!(counts().await, [1, 1]);
    set_policy(&w, w.alice, |p| p.blocked_tags.clear()).await;
    assert_eq!(counts().await, [2, 2]);
}
