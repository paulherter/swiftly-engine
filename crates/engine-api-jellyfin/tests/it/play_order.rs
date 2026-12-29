//! Two devices on one title: only the newest play session moves the person's place in it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::{Value, json};

use crate::common::*;

const SEC: i64 = 10_000_000; // ticks

struct Two {
    w: World,
    phone: String,
    tv: String,
}

/// One person, a phone and a TV, and a film of 20 minutes.
async fn two() -> Two {
    let w = world();
    let file = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap().files[0].id;
    let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    i.duration_ms = Some(20 * 60_000);
    FileRepo::set_probe(&w.repos, file, i).unwrap();
    let login = async |device: &str| {
        let auth = format!(
            r#"MediaBrowser Client="App", Device="{device}", DeviceId="{device}", Version="1""#
        );
        let mut r = get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": "secret-pass"}));
        r.headers = vec![("authorization", auth)];
        let v = w.send(r).await.json();
        v["AccessToken"].as_str().unwrap().to_owned()
    };
    let (phone, tv) = (login("phone").await, login("tv").await);
    Two { w, phone, tv }
}

impl Two {
    fn wait(&self, sec: i64) {
        self.w.clock.fetch_add(sec * 1000, Ordering::SeqCst);
    }

    async fn send(&self, token: &str, what: &str, session: &str, sec: i64, more: Value) {
        let mut body = json!({"ItemId": self.w.movie.to_string(), "PositionTicks": sec * SEC,
            "PlaySessionId": session, "PlayMethod": "DirectPlay", "CanSeek": true});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        let uri = format!("/Sessions/Playing{what}");
        let r = self
            .w
            .send(get(&uri).method(Method::POST).token(token).json(body))
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{uri}");
    }

    async fn phone(&self, what: &str, sec: i64) {
        self.send(&self.phone, what, "p", sec, json!({})).await;
    }

    async fn tv(&self, what: &str, sec: i64) {
        self.send(&self.tv, what, "t", sec, json!({})).await;
    }

    /// The stored position in seconds.
    fn position(&self) -> i64 {
        let d = UserItemDataRepo::get(&self.w.repos, self.w.alice, "movie:1").unwrap();
        d.map_or(0, |d| d.position_ms / 1000)
    }
}

#[tokio::test]
async fn a_late_stop_from_the_phone_keeps_the_tv_position() {
    let t = two().await;
    t.phone("", 0).await;
    t.wait(250);
    t.phone("/Progress", 250).await;
    t.wait(60);
    t.tv("", 250).await;
    t.wait(350);
    t.tv("/Progress", 600).await;
    assert_eq!(t.position(), 600);
    t.phone("/Stopped", 250).await;
    assert_eq!(t.position(), 600);
    // Also when the TV has stopped before, and hours later.
    t.tv("/Stopped", 610).await;
    t.wait(3 * 3600);
    t.phone("/Stopped", 250).await;
    assert_eq!(t.position(), 610);
}

#[tokio::test]
async fn the_phone_going_on_playing_takes_over() {
    let t = two().await;
    t.phone("", 100).await;
    t.wait(10);
    t.tv("", 100).await;
    t.wait(10);
    t.tv("/Progress", 110).await;
    // Paused in a pocket: the same place again and again.
    t.phone("/Progress", 100).await;
    t.wait(10);
    t.phone("/Progress", 100).await;
    assert_eq!(t.position(), 110);
    for sec in [110, 120, 130] {
        t.wait(10);
        t.phone("/Progress", sec).await;
    }
    assert_eq!(t.position(), 130);
    t.phone("/Stopped", 131).await;
    assert_eq!(t.position(), 131);
}

#[tokio::test]
async fn the_same_session_counts_after_hours() {
    let t = two().await;
    t.tv("", 100).await;
    t.wait(5 * 3600);
    t.tv("/Stopped", 200).await;
    assert_eq!(t.position(), 200);
}

#[tokio::test]
async fn a_failed_stop_changes_nothing() {
    let t = two().await;
    t.tv("", 300).await;
    t.wait(10);
    t.send(&t.tv, "/Stopped", "t", 0, json!({"Failed": true}))
        .await;
    assert_eq!(t.position(), 300);
}

#[tokio::test]
async fn start_at_zero_keeps_the_resume_point() {
    let t = two().await;
    t.tv("/Stopped", 300).await;
    t.tv("", 0).await;
    assert_eq!(t.position(), 300);
    t.wait(10);
    t.tv("/Progress", 310).await;
    assert_eq!(t.position(), 310);
}

/// The memory of sessions is empty after a restart: whoever reports first counts.
#[tokio::test]
async fn an_unknown_session_after_a_restart_still_counts() {
    let t = two().await;
    t.phone("/Stopped", 250).await;
    assert_eq!(t.position(), 250);
}

#[tokio::test]
async fn a_film_watched_again_can_be_resumed() {
    let t = two().await;
    let resume = async || {
        let r = t.w.send(get("/UserItems/Resume").token(&t.tv)).await;
        r.json()["Items"].as_array().unwrap().clone()
    };
    t.tv("/Stopped", 1190).await;
    assert!(resume().await.is_empty(), "watched to the end");
    t.wait(24 * 3600);
    t.tv("", 0).await;
    t.wait(480);
    t.tv("/Stopped", 480).await;
    let list = resume().await;
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0]["UserData"]["Played"], false,
        "begun again is not watched"
    );
    assert_eq!(list[0]["UserData"]["PlaybackPositionTicks"], 480 * SEC);
    let r =
        t.w.send(get("/Items?Recursive=true&Filters=IsResumable").token(&t.tv))
            .await;
    assert_eq!(r.json()["TotalRecordCount"], 1);
    // Marked as watched the place goes, and the film leaves the row.
    let uri = format!("/UserPlayedItems/{}", list[0]["Id"].as_str().unwrap());
    let r = t.w.send(get(&uri).method(Method::POST).token(&t.tv)).await;
    assert_eq!(r.json()["Played"], true);
    assert_eq!(r.json()["PlaybackPositionTicks"], 0);
    assert!(resume().await.is_empty());
}

#[tokio::test]
async fn the_first_minutes_take_no_tick_away() {
    let t = two().await;
    t.tv("/Stopped", 1190).await;
    t.wait(3600);
    t.tv("", 0).await;
    t.wait(20);
    t.tv("/Progress", 20).await;
    t.tv("/Stopped", 25).await;
    let r =
        t.w.send(get("/Items?Recursive=true&Filters=IsPlayed").token(&t.tv))
            .await
            .json();
    assert_eq!(r["TotalRecordCount"], 1);
    assert_eq!(r["Items"][0]["UserData"]["PlaybackPositionTicks"], 0);
}

/// Rows of an older version or an import that say both: begun when it was played lately, else watched.
#[tokio::test]
async fn a_row_that_says_both_shows_one() {
    let t = two().await;
    t.tv("/Stopped", 1190).await;
    let mut d = UserItemDataRepo::get(&t.w.repos, t.w.alice, "movie:1")
        .unwrap()
        .unwrap();
    d.position_ms = 480_000;
    UserItemDataRepo::set(&t.w.repos, d).unwrap();
    let ask = async |filter: &str, token: &str| {
        let uri = format!("/Items?Recursive=true&Filters={filter}");
        t.w.send(get(&uri).token(token)).await.json()
    };
    let r = ask("IsResumable", &t.tv).await;
    assert_eq!(r["TotalRecordCount"], 1);
    assert_eq!(r["Items"][0]["UserData"]["Played"], false);
    assert_eq!(ask("IsPlayed", &t.tv).await["TotalRecordCount"], 0);
    t.wait(61 * 24 * 3600);
    let phone = t.w.login("alice").await;
    assert_eq!(ask("IsResumable", &phone).await["TotalRecordCount"], 0);
    let r = ask("IsPlayed", &phone).await;
    assert_eq!(r["TotalRecordCount"], 1);
    assert_eq!(r["Items"][0]["UserData"]["PlaybackPositionTicks"], 0);
}

#[tokio::test]
async fn endpoint_tells_home_from_away() {
    let w = world();
    let t = w.login("alice").await;
    let ask = async |peer: &str, forwarded: Option<&str>| {
        let mut r = get("/System/Endpoint").token(&t).peer(peer);
        if let Some(f) = forwarded {
            r.headers.push(("x-forwarded-for", f.into()));
        }
        let v = w.send(r).await.json();
        (
            v["IsLocal"].as_bool().unwrap(),
            v["IsInNetwork"].as_bool().unwrap(),
        )
    };
    // Through a trusted proxy the address behind it decides.
    assert_eq!(ask("127.0.0.1", Some("203.0.113.7")).await, (false, false));
    assert_eq!(ask("127.0.0.1", Some("192.168.1.5")).await, (false, true));
    assert_eq!(ask("192.168.1.9", None).await, (false, true));
    assert_eq!(ask("127.0.0.1", None).await, (true, true));
}

#[tokio::test]
async fn a_ping_keeps_the_session_listed_as_playing() {
    let t = two().await;
    t.tv("", 100).await;
    t.send(&t.tv, "/Progress", "t", 100, json!({"IsPaused": true}))
        .await;
    let ping = async |id: &str| {
        let uri = format!("/Sessions/Playing/Ping{id}");
        let r = t.w.send(get(&uri).method(Method::POST).token(&t.tv)).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    };
    let playing = async || {
        let v = t.w.send(get("/Sessions").token(&t.tv)).await.json();
        let list = v.as_array().unwrap().clone();
        list.iter()
            .find(|s| s["NowPlayingItem"].is_object())
            .map(|s| s["PlayState"]["PositionTicks"].as_i64().unwrap() / SEC)
    };
    // An entry without news is dropped after ten minutes; the pings carry it past that.
    for _ in 0..4 {
        t.wait(290);
        ping("?playSessionId=t").await;
    }
    assert_eq!(playing().await, Some(100), "paused: the position stands");
    ping("").await;
    ping("?playSessionId=other").await;
    t.wait(11 * 60);
    ping("?playSessionId=other").await;
    assert_eq!(playing().await, None);
}
