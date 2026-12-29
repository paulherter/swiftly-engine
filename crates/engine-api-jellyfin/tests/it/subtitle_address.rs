//! The subtitle address of `PlaybackInfo` carries the key of the one who asked (`?ApiKey=`, as
//! Jellyfin's `StreamInfo.GetSubtitleStreamInfo` writes it): a player opens it without a header, also
//! after a restart, when the grants for token-less players are forgotten. The key opens nothing that
//! the account may not see at that moment.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use crate::rights::set;
use axum::http::{Method, StatusCode};
use common::*;
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::{AccessSchedule, Id, ScheduleDay};
use serde_json::json;

const HOME: &str = "192.168.1.20";
const AWAY: &str = "8.8.8.8";

/// The address as a video player opens it: nothing but the address.
fn bare(uri: &str, ip: &str) -> Req<'static> {
    Req {
        headers: vec![],
        ..get(uri).peer(ip)
    }
}

/// Bob plays the film; the subtitle address he got and his token.
async fn address(w: &World) -> (String, String) {
    let file = w.root.join("movies/Movie (2020).en.srt");
    std::fs::write(file, "1\n00:00:01,500 --> 00:00:03,000\nHello\n").unwrap();
    let t = w.login("bob").await;
    let r = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .method(Method::POST)
                .peer(HOME)
                .token(&t)
                .json(json!({"DeviceProfile": {"SubtitleProfiles": [{"Format": "vtt", "Method": "External"}]}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let url = j["MediaSources"][0]["MediaStreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["IsExternal"] == true)
        .unwrap()["DeliveryUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    (url, t)
}

/// The engine starts again on the same database: whatever lived in memory only is gone.
fn restart(w: &mut World) {
    let clock = std::sync::Arc::clone(&w.clock);
    w.core = Core::with_clock(
        Repos::from_one(w.repos.clone()),
        CoreConfig {
            server_id: Id::from_bytes([0xab; 16]),
            server_name: "Test Engine".into(),
            quick_connect_enabled: true,
        },
        Box::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)),
    );
    w.app = engine_api_jellyfin::router(w.core.clone());
}

#[tokio::test]
async fn the_address_alone_opens_the_subtitle_also_after_a_restart() {
    let mut w = world();
    let (url, t) = address(&w).await;
    let before = w.send(bare(&url, HOME)).await;
    assert_eq!(before.status, StatusCode::OK);
    restart(&mut w);
    let after = w.send(bare(&url, HOME)).await;
    assert_eq!(after.status, StatusCode::OK);
    assert_eq!(after.body, before.body);
    assert!(url.ends_with(&format!("/Stream.vtt?ApiKey={t}")));
    // Without the key the address stays shut, and so does one with a wrong key.
    let plain = url.split('?').next().unwrap();
    for shut in [plain.to_owned(), format!("{plain}?ApiKey=0123456789abcdef")] {
        let r = w.send(bare(&shut, HOME)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn an_item_that_is_only_looked_at_shows_no_key() {
    let w = world();
    let (_, t) = address(&w).await;
    let r = w
        .send(get(&format!("/Items/{}?Fields=MediaSources", w.movie)).token(&t))
        .await;
    assert!(!String::from_utf8(r.body).unwrap().contains(&t));
}

/// What the old address answers after a restart and a change of the account.
async fn answer_after(change: impl FnOnce(&World), ip: &str) -> StatusCode {
    let mut w = world();
    let (url, _) = address(&w).await;
    restart(&mut w);
    assert_eq!(w.send(bare(&url, HOME)).await.status, StatusCode::OK);
    change(&w);
    w.send(bare(&url, ip)).await.status
}

#[tokio::test]
async fn a_device_that_signed_out_is_shut_out() {
    let mut w = world();
    let (url, t) = address(&w).await;
    restart(&mut w);
    assert_eq!(w.send(bare(&url, HOME)).await.status, StatusCode::OK);
    let out = get("/Sessions/Logout").method(Method::POST).token(&t);
    assert!(w.send(out).await.status.is_success());
    let r = w.send(bare(&url, HOME)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_locked_account_is_shut_out() {
    let s = answer_after(|w| set(w, w.bob, |p| p.is_disabled = true), HOME).await;
    assert!(matches!(s.as_u16(), 401 | 403), "{s}");
}

#[tokio::test]
async fn a_library_that_was_taken_away_is_shut() {
    let s = answer_after(
        |w| {
            set(w, w.bob, |p| {
                p.enable_all_folders = false;
                p.enabled_folders = vec![];
            });
        },
        HOME,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_device_that_is_no_longer_allowed_is_shut_out() {
    let s = answer_after(
        |w| {
            set(w, w.bob, |p| {
                p.enable_all_devices = false;
                p.enabled_devices = vec!["other".into()];
            });
        },
        HOME,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn outside_the_allowed_hours_it_is_shut() {
    // The clock of the tests stands at Tuesday 23:13 in Berlin.
    let morning = AccessSchedule {
        day_of_week: ScheduleDay::Tuesday,
        start_minute: 8 * 60,
        end_minute: 9 * 60,
    };
    let s = answer_after(
        |w| set(w, w.bob, |p| p.access_schedules = vec![morning]),
        HOME,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn away_from_home_it_is_shut_without_that_right() {
    let s = answer_after(|w| set(w, w.bob, |p| p.enable_remote_access = false), AWAY).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn without_the_right_to_play_it_is_shut() {
    let s = answer_after(|w| set(w, w.bob, |p| p.enable_media_playback = false), HOME).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
