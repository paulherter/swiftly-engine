//! What a person does: favourites, plays, playlists and their app passwords.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_api_opensubsonic::token_for;
use engine_domain::{SettingRepo, UserItemDataRepo, UserRepo};

use crate::common::*;

#[tokio::test]
async fn star_and_unstar_show_in_getstarred2_and_the_song() {
    let w = world();
    let j = w
        .call(
            "alice",
            &format!(
                "star?id={}&albumId={}&artistId={}",
                w.song1, w.safe, w.artist
            ),
        )
        .await;
    assert_eq!(j["status"], "ok");
    let s = w.call("alice", "getStarred2").await;
    assert_eq!(names(&s["starred2"]["song"]), ["Song One"]);
    assert_eq!(names(&s["starred2"]["album"]), ["Safe Album"]);
    assert_eq!(names(&s["starred2"]["artist"]), ["Band"]);
    let song = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert!(song["song"]["starred"].as_str().unwrap().ends_with('Z'));
    let b = w.call("bob", "getStarred2").await;
    assert!(b["starred2"]["song"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(
        w.call("alice", &format!("unstar?id={}", w.song1)).await["status"],
        "ok"
    );
    let s = w.call("alice", "getStarred2").await;
    assert!(s["starred2"]["song"].as_array().is_none_or(Vec::is_empty));
    let s = w.call("alice", "getAlbumList2?type=starred").await;
    assert_eq!(names(&s["albumList2"]["album"]), ["Safe Album"]);
}

#[tokio::test]
async fn newest_favourite_is_first_and_playing_keeps_its_date() {
    let w = world();
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(30));
    w.call("alice", &format!("star?id={}", w.song1)).await;
    pause().await;
    w.call("alice", &format!("star?id={}", w.song2)).await;
    let s = w.call("alice", "getStarred2").await;
    assert_eq!(names(&s["starred2"]["song"]), ["Song Two", "Song One"]);
    let one = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    let date = one["song"]["starred"].as_str().unwrap().to_owned();

    // A play moves the play state, not the favourite date.
    pause().await;
    w.call("alice", &format!("scrobble?id={}", w.song1)).await;
    let one = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(one["song"]["playCount"], 1);
    assert_eq!(one["song"]["starred"].as_str().unwrap(), date);
    let s = w.call("alice", "getStarred2").await;
    assert_eq!(names(&s["starred2"]["song"]), ["Song Two", "Song One"]);

    // Starring a song again that is already starred keeps its day; unstar and star moves it up.
    pause().await;
    w.call("alice", &format!("star?id={}", w.song1)).await;
    let one = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(one["song"]["starred"].as_str().unwrap(), date);
    w.call("alice", &format!("unstar?id={}", w.song1)).await;
    pause().await;
    w.call("alice", &format!("star?id={}", w.song1)).await;
    let s = w.call("alice", "getStarred2").await;
    assert_eq!(names(&s["starred2"]["song"]), ["Song One", "Song Two"]);
    let one = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_ne!(one["song"]["starred"].as_str().unwrap(), date);
}

#[tokio::test]
async fn scrobble_counts_a_play_through_the_play_state_code() {
    let w = world();
    w.call(
        "alice",
        &format!("scrobble?id={}&submission=false", w.song1),
    )
    .await;
    let s = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(s["song"]["playCount"].as_i64().unwrap_or(0), 0);
    let j = w
        .call(
            "alice",
            &format!("scrobble?id={}&time=1700000000000", w.song1),
        )
        .await;
    assert_eq!(j["status"], "ok");
    w.call("alice", &format!("scrobble?id={}", w.song1)).await;
    let s = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(s["song"]["playCount"], 2);
    assert!(s["song"]["played"].is_string());
    let ud = UserItemDataRepo::get(&w.store, w.alice, "Track:Song One")
        .unwrap()
        .unwrap();
    assert_eq!(ud.play_count, 2);
    assert!(ud.played);
    let bob = w.call("bob", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(bob["song"]["playCount"].as_i64().unwrap_or(0), 0);
    let r = w.call("alice", "getAlbumList2?type=frequent").await;
    assert_eq!(names(&r["albumList2"]["album"]), ["Safe Album"]);
}

#[tokio::test]
async fn an_offline_day_sent_twice_counts_once_and_a_lost_song_holds_nothing_back() {
    let w = world();
    let day = format!(
        "scrobble?id={}&time=1700000000000&id=00000000000000000000000000000000&time=1700000200000&id={}&time=1700000400000",
        w.song1, w.song1
    );
    for _ in 0..2 {
        assert_eq!(w.call("alice", &day).await["status"], "ok");
    }
    let s = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(s["song"]["playCount"], 2);
}

#[tokio::test]
async fn playlists_are_created_changed_and_deleted() {
    let w = world();
    let j = w
        .call(
            "alice",
            &format!(
                "createPlaylist?name=Road&songId={}&songId={}",
                w.song1, w.song2
            ),
        )
        .await;
    let p = &j["playlist"];
    let id = p["id"].as_str().unwrap().to_owned();
    assert_eq!(p["name"], "Road");
    assert_eq!(p["songCount"], 2);
    assert_eq!(p["owner"], "alice");
    assert_eq!(names(&p["entry"]), ["Song One", "Song Two"]);
    let all = w.call("alice", "getPlaylists").await;
    assert_eq!(names(&all["playlists"]["playlist"]), ["Road"]);
    // Both songs have 200 s: the list shows the sum and the count, not 0.
    assert_eq!(all["playlists"]["playlist"][0]["duration"], 400, "{all}");
    assert_eq!(all["playlists"]["playlist"][0]["songCount"], 2);
    let r = w
        .call(
            "alice",
            &format!(
                "updatePlaylist?playlistId={id}&name=Trip&songIndexToRemove=0&songIdToAdd={}",
                w.song1
            ),
        )
        .await;
    assert_eq!(r["status"], "ok");
    let g = w.call("alice", &format!("getPlaylist?id={id}")).await;
    assert_eq!(g["playlist"]["name"], "Trip");
    assert_eq!(names(&g["playlist"]["entry"]), ["Song Two", "Song One"]);
    let r = w
        .call(
            "alice",
            &format!("createPlaylist?playlistId={id}&songId={}", w.song2),
        )
        .await;
    assert_eq!(names(&r["playlist"]["entry"]), ["Song Two"]);
    assert_eq!(
        w.call("alice", &format!("deletePlaylist?id={id}")).await["status"],
        "ok"
    );
    assert_eq!(
        w.call("alice", &format!("getPlaylist?id={id}")).await["error"]["code"],
        70
    );
    let all = w.call("alice", "getPlaylists").await;
    assert!(
        all["playlists"]["playlist"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
}

#[tokio::test]
async fn app_passwords_are_made_listed_used_and_revoked() {
    let w = world();
    let j = w
        .call("alice", "swiftlyCreateAppPassword?name=Symfonium")
        .await;
    assert_eq!(j["status"], "ok", "{j}");
    let secret = j["appPassword"]["secret"].as_str().unwrap().to_owned();
    let id = j["appPassword"]["id"].as_str().unwrap().to_owned();
    assert!(secret.len() >= 40);
    let l = w.call("alice", "swiftlyGetAppPasswords").await;
    assert_eq!(names(&l["appPasswords"]["appPassword"]), ["Symfonium"]);
    assert!(
        !l.to_string().contains(&secret),
        "the list never shows a secret"
    );
    let stored = SettingRepo::get(&w.store, "subsonic.app_passwords")
        .unwrap()
        .unwrap()
        .to_string();
    assert!(!stored.contains(&secret), "{stored}");
    let t = token_for(&secret, "abc123");
    let r = w
        .get(&format!("/rest/ping?u=alice&t={t}&s=abc123&f=json"))
        .await
        .json();
    assert_eq!(r["status"], "ok");
    let r = w
        .get(&format!("/rest/ping?apiKey={secret}&f=json"))
        .await
        .json();
    assert_eq!(r["status"], "ok");
    let r = w
        .get(&format!(
            "/rest/swiftlyCreateAppPassword?apiKey={secret}&name=X&f=json"
        ))
        .await
        .json();
    assert_eq!(r["status"], "failed");
    assert_eq!(
        w.call("bob", &format!("swiftlyDeleteAppPassword?id={id}"))
            .await["error"]["code"],
        70
    );
    let r = w.call("bob", "swiftlyGetAppPasswords").await;
    assert!(
        r["appPasswords"]["appPassword"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(
        w.call("bob", "swiftlyCreateAppPassword?name=X&user=alice")
            .await["error"]["code"],
        50
    );
    assert_eq!(
        w.call("alice", &format!("swiftlyDeleteAppPassword?id={id}"))
            .await["status"],
        "ok"
    );
    let r = w
        .get(&format!("/rest/ping?u=alice&t={t}&s=abc123&f=json"))
        .await
        .json();
    // A revoked secret's token can no longer be checked: 41 sends the client back to `p`.
    assert_eq!(r["error"]["code"], 41);
    let r = w
        .get(&format!("/rest/ping?apiKey={secret}&f=json"))
        .await
        .json();
    assert_eq!(r["error"]["code"], 44);
}

#[tokio::test]
async fn get_user_and_scan_status_answer() {
    let w = world();
    let j = w.call("alice", "getUser").await;
    assert_eq!(j["user"]["username"], "alice");
    assert_eq!(j["user"]["streamRole"], true);
    let j = w.call("alice", "getScanStatus").await;
    assert_eq!(j["scanStatus"]["scanning"], false);
    assert_eq!(j["scanStatus"]["count"], 3);
    assert_eq!(w.call("alice", "getNoSuchThing").await["error"]["code"], 70);
}

/// A signed-in token obeys the person's remote-access rule on the app-password routes too.
#[tokio::test]
async fn app_password_routes_refuse_a_remote_request_of_a_no_remote_person() {
    let w = world();
    let ok = w
        .core
        .login(engine_core::LoginRequest {
            username: "alice".into(),
            password: Some(PASSWORD.to_owned().into()),
            client: engine_auth::ClientAuth {
                client: "Swiftly".into(),
                device: "Phone".into(),
                device_id: "phone-1".into(),
                version: String::new(),
                token: None,
            },
            ip: "192.168.1.20".into(),
            local: true,
        })
        .unwrap();
    let token = ok.token.expose().to_owned();
    let mut u = UserRepo::get(&w.store, w.alice).unwrap().unwrap();
    u.policy.enable_remote_access = false;
    UserRepo::set_policy(&w.store, w.alice, u.policy).unwrap();
    for path in [
        "/rest/swiftlyGetAppPasswords?f=json",
        "/rest/swiftlyCreateAppPassword?name=X&f=json",
    ] {
        let mut req = axum::http::Request::builder()
            .uri(path)
            .header("x-emby-token", &token)
            .body(axum::body::Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(engine_api_opensubsonic::TestPeer(
                "8.8.8.8".parse().unwrap(),
            ));
        let res = tower::ServiceExt::oneshot(w.app.clone(), req)
            .await
            .unwrap();
        let body = http_body_util::BodyExt::collect(res.into_body())
            .await
            .unwrap()
            .to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["subsonic-response"]["status"], "failed", "{path}");
        assert_eq!(v["subsonic-response"]["error"]["code"], 50, "{path}");
    }
    // The same token from the home network still works.
    let r = w
        .send(
            axum::http::Method::GET,
            "/rest/swiftlyGetAppPasswords?f=json",
            &[("x-emby-token", &token)],
            None,
        )
        .await
        .json();
    assert_eq!(r["status"], "ok", "{r}");
}
