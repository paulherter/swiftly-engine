//! Replay: the play history keeps what actually happened (watched time without pauses and
//! seeks, aborted or not), obeys the server switch and survives the sweep.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use axum::http::Method;
use engine_domain::{PlayEvent, PlayEventRepo, SettingRepo};
use serde_json::json;
use std::sync::atomic::Ordering;

const SEC: i64 = 10_000_000; // one second in ticks

async fn send(w: &World, t: &str, path: &str, pos_s: i64, paused: bool) {
    let r = w
        .send(get(path).method(Method::POST).token(t).json(
            json!({"ItemId": w.movie.to_string(), "PositionTicks": pos_s * SEC,
                   "IsPaused": paused, "PlayMethod": "DirectPlay", "CanSeek": true}),
        ))
        .await;
    assert!(r.status.is_success(), "{path}");
}

fn advance(w: &World, secs: i64) {
    w.clock.fetch_add(secs * 1000, Ordering::SeqCst);
}

fn stops(w: &World) -> Vec<PlayEvent> {
    let mut v: Vec<_> = PlayEventRepo::recent(&w.repos, 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "stop")
        .collect();
    v.sort_by_key(|e| e.at);
    v
}

#[tokio::test]
async fn the_stop_row_counts_play_time_without_pauses_and_seeks() {
    let w = world();
    let t = w.login("alice").await;
    send(&w, &t, "/Sessions/Playing", 0, false).await;
    advance(&w, 10);
    send(&w, &t, "/Sessions/Playing/Progress", 10, false).await; // +10 s
    advance(&w, 10);
    send(&w, &t, "/Sessions/Playing/Progress", 10, true).await; // paused: +0
    advance(&w, 30);
    send(&w, &t, "/Sessions/Playing/Progress", 10, false).await; // 30 s paused: +0
    advance(&w, 5);
    send(&w, &t, "/Sessions/Playing/Progress", 15, false).await; // +5 s
    advance(&w, 2);
    send(&w, &t, "/Sessions/Playing/Progress", 80, false).await; // seek: +0
    advance(&w, 3);
    send(&w, &t, "/Sessions/Playing/Stopped", 83, false).await; // +3 s
    let s = stops(&w);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].watched_ms, 18_000);
    assert!(s[0].completed, "a 100 s item counts as played");
    assert_eq!(s[0].user_id, w.alice);
    assert_eq!(s[0].client, "Swiftly");
    assert!(!s[0].title.is_empty());
    let starts: Vec<_> = PlayEventRepo::recent(&w.repos, 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "start")
        .collect();
    assert_eq!((starts.len(), starts[0].watched_ms), (1, 0));
}

#[tokio::test]
async fn an_early_stop_is_aborted() {
    let w = world();
    let t = w.login("alice").await;
    send(&w, &t, "/Sessions/Playing", 0, false).await;
    advance(&w, 3);
    send(&w, &t, "/Sessions/Playing/Stopped", 2, false).await;
    let s = stops(&w);
    assert_eq!((s[0].watched_ms, s[0].completed), (2_000, false));
}

#[tokio::test]
async fn switch_off_writes_nothing_and_keeps_old_rows() {
    let w = world();
    let t = w.login("alice").await;
    send(&w, &t, "/Sessions/Playing", 0, false).await;
    advance(&w, 3);
    send(&w, &t, "/Sessions/Playing/Stopped", 2, false).await;
    let before = PlayEventRepo::recent(&w.repos, 100).unwrap().len();
    assert_eq!(before, 2);
    SettingRepo::set(&w.repos, "stats.play_history", json!(false), 1).unwrap();
    advance(&w, 10);
    send(&w, &t, "/Sessions/Playing", 0, false).await;
    advance(&w, 3);
    send(&w, &t, "/Sessions/Playing/Stopped", 2, false).await;
    assert_eq!(PlayEventRepo::recent(&w.repos, 100).unwrap().len(), before);
}

#[tokio::test]
async fn rows_older_than_a_year_survive_the_sweep() {
    let w = world();
    PlayEventRepo::insert(
        &w.repos,
        PlayEvent {
            id: engine_auth::fresh_id(),
            user_id: w.alice,
            item_id: w.movie,
            kind: "stop".into(),
            position_ms: 1,
            method: String::new(),
            client: "Swiftly".into(),
            device_name: "Mac".into(),
            at: 1,
            watched_ms: 5,
            completed: false,
            title: "Old".into(),
        },
    )
    .unwrap();
    w.clock.store(3 * 365 * 24 * 3600 * 1000, Ordering::SeqCst);
    w.core.sweep();
    assert_eq!(PlayEventRepo::recent(&w.repos, 10).unwrap().len(), 1);
}
