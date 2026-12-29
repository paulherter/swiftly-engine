//! User rights beyond the basics, on the Jellyfin routes: deletion, session limit, lockout, remote
//! access, tags, schedules, devices. Each rule has its bypass attempts next to it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{World, get, get_dev, world, world_that_deletes};
use engine_domain::{AccessSchedule, Id, Policy, ScheduleDay, UserRepo};
use serde_json::json;

pub(crate) fn set(w: &World, user: Id, f: impl FnOnce(&mut Policy)) {
    let mut p = UserRepo::get(&w.repos, user).unwrap().unwrap().policy;
    f(&mut p);
    UserRepo::set_policy(&w.repos, user, p).unwrap();
}

fn admin(w: &World) {
    set(w, w.alice, |p| p.is_administrator = true);
}

async fn login_as(w: &World, user: &str, device: &str, pw: &str, peer: &str) -> common::Resp {
    w.send(
        get_dev("/Users/AuthenticateByName", device)
            .method(Method::POST)
            .peer(peer)
            .json(json!({"Username": user, "Pw": pw})),
    )
    .await
}

const LAN: &str = "192.168.1.20";
const WAN: &str = "8.8.8.8";

fn movie_file(w: &World) -> std::path::PathBuf {
    w.root.join("movies").join("Movie (2020).mkv")
}

#[tokio::test]
async fn deleting_needs_the_right_and_removes_the_file() {
    let w = world_that_deletes();
    let path = movie_file(&w);
    let url = format!("/Items/{}", w.movie);
    let bob = w.login("bob").await;
    // no right: 403 and the file stays
    let r = w.send(get(&url).method(Method::DELETE).token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(path.exists());
    // bypass: naming another user who may delete does not lend the right
    set(&w, w.alice, |p| p.enable_content_deletion = true);
    let r = w
        .send(
            get(&format!("{url}?userId={}", w.alice))
                .method(Method::DELETE)
                .token(&bob),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(path.exists());
    // an administrator without the right is refused too (Jellyfin's rule)
    admin(&w);
    set(&w, w.alice, |p| p.enable_content_deletion = false);
    let alice = w.login("alice").await;
    let r = w.send(get(&url).method(Method::DELETE).token(&alice)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // the right for one library only: allowed there, hidden (404) elsewhere
    set(&w, w.bob, |p| {
        p.enable_content_deletion_from_folders = vec![w.lib_movies];
    });
    let r = w
        .send(
            get(&format!("/Items/{}", w.secret_movie))
                .method(Method::DELETE)
                .token(&bob),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(get(&url).method(Method::DELETE).token(&bob)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(!path.exists(), "the file is gone from the disk");
    let r = w.send(get(&url).token(&bob)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // the general right works on the batch route; an unknown id is 404
    set(&w, w.alice, |p| p.enable_content_deletion = true);
    let r = w
        .send(
            get(&format!("/Items?ids={}", w.secret_movie))
                .method(Method::DELETE)
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(!w.root.join("private").join("Secret (2021).mkv").exists());
}

/// The version that ships: every right and the switch for hidden features are on, and still nothing goes.
#[tokio::test]
async fn no_app_deletes_files_while_that_is_not_released() {
    let w = world();
    admin(&w);
    set(&w, w.alice, |p| {
        p.enable_content_deletion = true;
        p.enable_content_deletion_from_folders = vec![w.lib_movies, w.lib_shows, w.lib_private];
    });
    let alice = w.login("alice").await;
    for url in [
        format!("/Items/{}", w.movie),
        format!("/Items?ids={},{}", w.movie, w.secret_movie),
    ] {
        let r = w.send(get(&url).method(Method::DELETE).token(&alice)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{url}");
        let said = String::from_utf8_lossy(&r.body).into_owned();
        assert!(said.contains("Nothing was deleted"), "{said}");
    }
    assert!(movie_file(&w).exists());
    assert!(w.root.join("private").join("Secret (2021).mkv").exists());
    let r = w
        .send(get(&format!("/Items/{}", w.movie)).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK, "it is still in the library");
    assert_eq!(r.json()["CanDelete"], json!(false));
}

#[tokio::test]
async fn the_session_limit_refuses_a_new_device() {
    let w = world();
    set(&w, w.bob, |p| p.max_active_sessions = 1);
    let r = login_as(&w, "bob", "dev-a", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = login_as(&w, "bob", "dev-b", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(
        String::from_utf8_lossy(&r.body).contains("maximum number of sessions"),
        "the reason is sent"
    );
    // the same device signs in again (it replaces itself)
    let r = login_as(&w, "bob", "dev-a", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    // bypass: another user's sessions do not count, and 0 means no limit
    let r = login_as(&w, "alice", "dev-b", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    set(&w, w.bob, |p| p.max_active_sessions = 0);
    let r = login_as(&w, "bob", "dev-b", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    // an idle device (30 minutes) does not hold the slot
    set(&w, w.bob, |p| p.max_active_sessions = 2);
    w.clock
        .fetch_add(31 * 60_000, std::sync::atomic::Ordering::SeqCst);
    let r = login_as(&w, "bob", "dev-c", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn too_many_wrong_passwords_lock_the_account() {
    let w = world();
    // default: no lock by count on the LAN
    for _ in 0..6 {
        let r = login_as(&w, "bob", "dev-1", "nope", LAN).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = login_as(&w, "bob", "dev-1", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    // the sign-in rate limit (10 a minute) is not what this test is about
    w.clock
        .fetch_add(2 * 60_000, std::sync::atomic::Ordering::SeqCst);
    set(&w, w.bob, |p| p.login_attempts_before_lockout = 3);
    // wrong passwords on the LAN never count towards the lock
    for _ in 0..4 {
        let r = login_as(&w, "bob", "dev-1", "nope", LAN).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    w.clock
        .fetch_add(2 * 60_000, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..3 {
        let r = login_as(&w, "bob", "dev-1", "nope", WAN).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    // locked for remote logins: even the right password fails; the LAN login still works
    let r = login_as(&w, "bob", "dev-1", "secret-pass", WAN).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = login_as(&w, "bob", "dev-1", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    // another account is untouched
    let r = login_as(&w, "alice", "dev-1", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    w.clock
        .fetch_add(16 * 60_000, std::sync::atomic::Ordering::SeqCst);
    let r = login_as(&w, "bob", "dev-1", "secret-pass", WAN).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn remote_access_and_the_remote_bitrate_limit() {
    let w = world();
    let early = login_as(&w, "bob", "dev-1", "secret-pass", WAN).await;
    assert_eq!(early.status, StatusCode::OK);
    let token = early.json()["AccessToken"].as_str().unwrap().to_owned();
    set(&w, w.bob, |p| {
        p.enable_remote_access = false;
        p.remote_client_bitrate_limit = 1_000_000;
    });
    let r = login_as(&w, "bob", "dev-1", "secret-pass", WAN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = login_as(&w, "bob", "dev-lan", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    // bypass: a token from before the rule is refused from outside, accepted on the LAN
    let r = w.send(get("/UserViews").token(&token).peer(WAN)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get("/UserViews").token(&token).peer(LAN)).await;
    assert_eq!(r.status, StatusCode::OK);
    // the person's own cap lowers what a remote client asks for, never on the LAN
    let s = w.core.authenticate(&token, None).unwrap();
    assert_eq!(
        w.core.capped_bitrate(&s, false, Some(8_000_000)),
        Some(1_000_000)
    );
    assert_eq!(w.core.capped_bitrate(&s, false, None), Some(1_000_000));
    assert_eq!(
        w.core.capped_bitrate(&s, true, Some(8_000_000)),
        Some(8_000_000)
    );
    assert_eq!(
        w.core.capped_bitrate(&s, false, Some(500_000)),
        Some(500_000)
    );
}

#[tokio::test]
async fn tags_hide_items_everywhere() {
    let w = world();
    let bob = w.login("bob").await;
    let all = format!(
        "/Items?userId={}&Recursive=true&IncludeItemTypes=Movie",
        w.bob
    );
    let count = |r: &common::Resp| r.json()["TotalRecordCount"].as_u64().unwrap();
    assert_eq!(count(&w.send(get(&all).token(&bob)).await), 1);
    w.repos.set_tags(w.movie, &["Kids"]);
    set(&w, w.bob, |p| p.blocked_tags = vec!["kids".into()]);
    assert_eq!(count(&w.send(get(&all).token(&bob)).await), 0);
    for url in [
        format!("/Items/{}", w.movie),
        format!("/Items/{}/PlaybackInfo?userId={}", w.movie, w.bob),
        format!("/Videos/{}/stream?static=true", w.movie),
    ] {
        let r = w.send(get(&url).token(&bob)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{url}");
    }
    // bypass: acting as alice without being admin is refused, and alice still sees it
    let r = w
        .send(get(&format!("/Items/{}?userId={}", w.movie, w.alice)).token(&bob))
        .await;
    assert!(!r.status.is_success());
    // allowed tags: only items with one of them
    set(&w, w.bob, |p| {
        p.blocked_tags = vec![];
        p.allowed_tags = vec!["family".into()];
    });
    assert_eq!(count(&w.send(get(&all).token(&bob)).await), 0);
    w.repos.set_tags(w.movie, &["Family"]);
    assert_eq!(count(&w.send(get(&all).token(&bob)).await), 1);
    // a series tag reaches its episodes
    set(&w, w.alice, |p| p.blocked_tags = vec!["nope".into()]);
    let alice = w.login("alice").await;
    let eps = format!(
        "/Items?userId={}&Recursive=true&IncludeItemTypes=Episode",
        w.alice
    );
    assert_eq!(count(&w.send(get(&eps).token(&alice)).await), 2);
    w.repos.set_tags(w.series, &["Nope"]);
    assert_eq!(count(&w.send(get(&eps).token(&alice)).await), 0);
}

#[tokio::test]
async fn schedules_block_login_and_playback_outside_the_hours() {
    let w = world();
    // 2023-11-14 22:13 UTC is Tuesday 23:13 in Berlin
    let tue = |a: u32, b: u32| AccessSchedule {
        day_of_week: ScheduleDay::Tuesday,
        start_minute: a,
        end_minute: b,
    };
    set(&w, w.bob, |p| {
        p.access_schedules = vec![tue(8 * 60, 9 * 60)]
    });
    let r = login_as(&w, "bob", "dev-1", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(&r.body).contains("not allowed access at this time"));
    set(&w, w.bob, |p| {
        p.access_schedules = vec![tue(23 * 60, 23 * 60 + 30)]
    });
    let r = login_as(&w, "bob", "dev-1", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    let bob = r.json()["AccessToken"].as_str().unwrap().to_owned();
    let play = format!("/Items/{}/PlaybackInfo?userId={}", w.movie, w.bob);
    assert_eq!(w.send(get(&play).token(&bob)).await.status, StatusCode::OK);
    // the hour passes: the old token neither plays nor browses
    w.clock
        .fetch_add(60 * 60_000, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        w.send(get(&play).token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w
        .send(get(&format!("/Videos/{}/stream?static=true", w.movie)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get("/UserViews").token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    // Everyday covers it; an administrator is not exempt from his own schedule on login
    set(&w, w.bob, |p| {
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute: 0,
            end_minute: 1440,
        }]
    });
    assert_eq!(w.send(get(&play).token(&bob)).await.status, StatusCode::OK);
}

#[tokio::test]
async fn only_listed_devices_may_sign_in() {
    let w = world();
    set(&w, w.bob, |p| {
        p.enable_all_devices = false;
        p.enabled_devices = vec!["Dev-OK".into()];
    });
    let r = login_as(&w, "bob", "dev-1", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = login_as(&w, "bob", "dev-ok", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
    let token = r.json()["AccessToken"].as_str().unwrap().to_owned();
    // bypass: removing the device later also stops its old token
    set(&w, w.bob, |p| p.enabled_devices = vec![]);
    let r = w.send(get_dev("/UserViews", "dev-ok").token(&token)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // administrators are exempt (Jellyfin `CanAccessDevice`)
    admin(&w);
    set(&w, w.alice, |p| {
        p.enable_all_devices = false;
        p.enabled_devices = vec![];
    });
    let r = login_as(&w, "alice", "dev-9", "secret-pass", LAN).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn the_policy_route_sets_and_shows_the_rights() {
    let w = world();
    admin(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let body = json!({
        "EnableContentDeletion": true,
        "MaxActiveSessions": 2,
        "LoginAttemptsBeforeLockout": 0,
        "BlockedTags": ["a", " b "],
        "AllowedTags": ["c"],
        "EnableAllDevices": false,
        "EnabledDevices": ["d1"],
        "AccessSchedules": [{"DayOfWeek": "Weekday", "StartHour": 8.5, "EndHour": 20.0}],
        "EnableContentDeletionFromFolders": [w.lib_movies.to_string()],
    });
    let url = format!("/Users/{}/Policy", w.bob);
    // bypass: bob cannot give himself rights
    let r = w
        .send(
            get(&url)
                .method(Method::POST)
                .token(&bob)
                .json(body.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&url).method(Method::POST).token(&alice).json(body))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w
        .send(get(&format!("/Users/{}", w.bob)).token(&alice))
        .await
        .json();
    let p = &v["Policy"];
    assert_eq!(p["EnableContentDeletion"], true);
    assert_eq!(p["MaxActiveSessions"], 2);
    assert_eq!(p["LoginAttemptsBeforeLockout"], 3);
    assert_eq!(p["BlockedTags"], json!(["a", "b"]));
    assert_eq!(p["AllowedTags"], json!(["c"]));
    assert_eq!(p["EnableAllDevices"], false);
    assert_eq!(p["EnabledDevices"], json!(["d1"]));
    assert_eq!(p["AccessSchedules"][0]["DayOfWeek"], "Weekday");
    assert_eq!(p["AccessSchedules"][0]["StartHour"], 8.5);
    assert_eq!(
        p["EnableContentDeletionFromFolders"][0],
        w.lib_movies.to_string()
    );
    let bad = json!({"AccessSchedules": [{"DayOfWeek": "Funday", "StartHour": 1, "EndHour": 2}]});
    let r = w
        .send(get(&url).method(Method::POST).token(&alice).json(bad))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_policy_route_sets_and_clears_the_age_limit() {
    let w = world();
    admin(&w);
    let alice = w.login("alice").await;
    let url = format!("/Users/{}/Policy", w.bob);
    let user = format!("/Users/{}", w.bob);
    let r = w
        .send(
            get(&url)
                .method(Method::POST)
                .token(&alice)
                .json(json!({"MaxParentalRating": 6})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w.send(get(&user).token(&alice)).await.json();
    assert_eq!(v["Policy"]["MaxParentalRating"], 6);
    // a policy without the field keeps the limit
    let r = w
        .send(
            get(&url)
                .method(Method::POST)
                .token(&alice)
                .json(json!({"MaxActiveSessions": 1})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w.send(get(&user).token(&alice)).await.json();
    assert_eq!(v["Policy"]["MaxParentalRating"], 6);
    let r = w
        .send(
            get(&url)
                .method(Method::POST)
                .token(&alice)
                .json(json!({"MaxParentalRating": null})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let v = w.send(get(&user).token(&alice)).await.json();
    assert!(v["Policy"]["MaxParentalRating"].is_null());
}

/// JF-2: `CanDownload` follows the user's download right (the rule `/Items/{id}/Download` checks)
/// and the kind of item: a movie or a track yes, a series (a folder) never.
#[tokio::test]
async fn can_download_follows_the_right_and_the_item_kind() {
    let w = world();
    // A track lives in a music library with the music switch on (tracks elsewhere stay hidden).
    let music_dir = w.root.join("music");
    std::fs::create_dir_all(&music_dir).unwrap();
    std::fs::write(music_dir.join("song.mp3"), common::bytes_of(900)).unwrap();
    let lib = engine_domain::LibraryRepo::create(
        &w.repos,
        engine_domain::NewLibrary {
            name: "Music".into(),
            kind: engine_domain::LibraryKind::Music,
            roots: vec![music_dir.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let dir = engine_domain::DirRef {
        library: lib.id,
        abs_path: music_dir,
    };
    engine_domain::DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let mut audio = common::file(&dir, "song.mp3", 900);
    audio.kind = engine_domain::FileKind::Audio;
    let track = engine_domain::ItemRepo::upsert_batch(
        &w.repos,
        vec![common::item(
            lib.id,
            engine_domain::ItemKind::Track,
            "Song",
            "track:1",
            None,
            None,
            vec![audio],
        )],
    )
    .unwrap()[0];
    // The right is on by default (Jellyfin's default too): start without it. Bob sees only the
    // movies library in the seeded world; give him the shows and the music one too.
    set(&w, w.bob, |p| {
        p.enable_content_downloading = false;
        p.enabled_folders.extend([w.lib_shows, lib.id]);
    });
    let bob = w.login("bob").await;
    let w = &w;
    let can = |id: Id, t: String| async move {
        let r = w
            .send(get(&format!("/Items/{id}?userId={}", w.bob)).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{id}");
        r.json()["CanDownload"].as_bool()
    };
    // Without the right nothing is downloadable.
    assert_eq!(can(w.movie, bob.clone()).await, Some(false));
    assert_eq!(can(track, bob.clone()).await, Some(false));
    assert_eq!(can(w.series, bob.clone()).await, Some(false));
    // With it: files yes, folders still no (Jellyfin's `BaseItem.CanDownload`).
    set(w, w.bob, |p| p.enable_content_downloading = true);
    let bob = w.login("bob").await;
    assert_eq!(can(w.movie, bob.clone()).await, Some(true));
    assert_eq!(can(track, bob.clone()).await, Some(true));
    assert_eq!(can(w.series, bob.clone()).await, Some(false));
    // The list answer agrees with the detail.
    let r = w
        .send(get("/Items?Recursive=true&IncludeItemTypes=Movie").token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let items = r.json()["Items"].as_array().unwrap().clone();
    assert!(items.iter().all(|i| i["CanDownload"] == true), "{items:?}");
}

/// 2023-11-14 22:13 UTC, the test clock, is Tuesday 23:13 in Berlin.
fn tuesday_night(p: &mut Policy) {
    p.access_schedules = vec![AccessSchedule {
        day_of_week: ScheduleDay::Tuesday,
        start_minute: 23 * 60,
        end_minute: 23 * 60 + 30,
    }];
}

fn an_hour_later(w: &World) {
    w.clock
        .fetch_add(60 * 60_000, std::sync::atomic::Ordering::SeqCst);
}

#[tokio::test]
async fn at_the_end_of_the_window_a_jellyfin_app_is_out() {
    let w = world();
    set(&w, w.bob, tuesday_night);
    let bob = w.login("bob").await;
    let lists = [
        "/UserViews".to_owned(),
        format!("/Items?userId={}&Recursive=true", w.bob),
        format!("/Items/{}", w.movie),
        format!("/Users/{}/Items/Latest", w.bob),
        format!("/Items/{}/Images/Primary", w.movie),
    ];
    for uri in &lists {
        let r = w.send(get(uri).token(&bob)).await;
        assert_ne!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
    an_hour_later(&w);
    for uri in &lists {
        let r = w.send(get(uri).token(&bob)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
        assert!(
            String::from_utf8_lossy(&r.body).contains("not allowed access at this time"),
            "{uri}: the text Jellyfin apps know"
        );
    }
    // Who is signed in, the last position and the sign-out keep working.
    for uri in ["/Users/Me".to_owned(), format!("/Users/{}", w.bob)] {
        assert_eq!(
            w.send(get(&uri).token(&bob)).await.status,
            StatusCode::OK,
            "{uri}"
        );
    }
    let post = |uri: &str, body: serde_json::Value| {
        w.send(get(uri).method(Method::POST).token(&bob).json(body))
    };
    let r = post(
        "/Sessions/Playing/Stopped",
        json!({"ItemId": w.movie, "PositionTicks": 50_000_000}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = post("/Sessions/Playing", json!({"ItemId": w.movie})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = post("/Sessions/Logout", json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // An administrator with hours of his own still runs the server.
    admin(&w);
    let alice = {
        set(&w, w.alice, |p| p.access_schedules.clear());
        w.login("alice").await
    };
    set(&w, w.alice, tuesday_night);
    assert_eq!(
        w.send(get("/Users").token(&alice)).await.status,
        StatusCode::OK
    );
}

/// The body of a film a player reads in one long request.
async fn film(w: &World, token: &str) -> axum::body::BodyDataStream {
    use tower::ServiceExt;
    let req = axum::http::Request::builder()
        .uri(format!(
            "/Videos/{}/stream?static=true&api_key={token}",
            w.movie
        ))
        .body(axum::body::Body::empty())
        .unwrap();
    let res = w.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body().into_data_stream();
    assert!(goes_on(&mut body).await, "the film starts");
    body
}

async fn goes_on(body: &mut axum::body::BodyDataStream) -> bool {
    use futures_util::StreamExt;
    matches!(body.next().await, Some(Ok(b)) if !b.is_empty())
}

/// A running film is one long request: it ends with the right to watch it, never as a clean end
/// of the file (a downloader would keep half a film).
#[tokio::test]
async fn a_running_film_ends_with_the_right_to_watch_it() {
    use futures_util::StreamExt;
    let w = world();
    std::fs::write(movie_file(&w), common::bytes_of(8 << 20)).unwrap();
    admin(&w);
    let boss = {
        let t = w.login("alice").await;
        w.core.authenticate(&t, None).unwrap()
    };
    let bob_policy = || UserRepo::get(&w.repos, w.bob).unwrap().unwrap().policy;
    let mut parents = film(&w, &w.login("alice").await).await;

    // The clock: the minute task ends it.
    set(&w, w.bob, tuesday_night);
    let mut running = film(&w, &w.login("bob").await).await;
    w.core.sweep();
    assert!(goes_on(&mut running).await, "inside the window");
    an_hour_later(&w);
    w.core.sweep();
    assert!(
        matches!(running.next().await, Some(Err(_))),
        "a broken body"
    );
    assert!(running.next().await.is_none());

    // A limit or a right that changes ends it at once.
    type Change = fn(&mut Policy, &World);
    let changes: [(&str, Change); 4] = [
        ("may not play", |p, _| p.enable_media_playback = false),
        ("library gone", |p, _| p.enabled_folders.clear()),
        ("hours closed", |p, _| tuesday_night(p)),
        ("blocked", |p, _| p.is_disabled = true),
    ];
    for (what, change) in changes {
        set(&w, w.bob, |p| {
            p.access_schedules.clear();
            p.is_disabled = false;
            p.enable_media_playback = true;
            p.enabled_folders = vec![w.lib_movies];
        });
        let mut running = film(&w, &w.login("bob").await).await;
        let mut p = bob_policy();
        p.enable_content_downloading = !p.enable_content_downloading;
        w.core.set_policy(&boss, w.bob, p.clone()).unwrap();
        assert!(goes_on(&mut running).await, "{what}: a change beside it");
        change(&mut p, &w);
        w.core.set_policy(&boss, w.bob, p).unwrap();
        assert!(
            matches!(running.next().await, Some(Err(_))),
            "{what}: the film ran on"
        );
    }

    // A new password: the old device's film ends with it.
    set(&w, w.bob, |p| {
        p.is_disabled = false;
        p.enable_media_playback = true;
        p.enabled_folders = vec![w.lib_movies];
    });
    let mut running = film(&w, &w.login("bob").await).await;
    w.core
        .change_password(&boss, w.bob, None, "fresh-from-dad-1", false)
        .unwrap();
    assert!(matches!(running.next().await, Some(Err(_))));
    assert!(goes_on(&mut parents).await, "the parents' film never stops");
}
