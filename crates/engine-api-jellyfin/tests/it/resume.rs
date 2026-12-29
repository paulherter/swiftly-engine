//! Resume / Continue Watching end to end: report playback, read it back from the resume list.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::*;
use serde_json::{Value, json};

const MIN: i64 = 60 * 10_000_000; // one minute in ticks

/// Gives a file a probed duration (the fixtures probe 100 s) and no metadata runtime.
fn set_duration(w: &World, file: Id, minutes: i64) {
    let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    i.duration_ms = Some(minutes * 60_000);
    FileRepo::set_probe(&w.repos, file, i).unwrap();
}

fn file_of(w: &World, item: Id) -> Id {
    ItemRepo::by_id(&w.repos, item).unwrap().unwrap().files[0].id
}

async fn report(w: &World, token: &str, path: &str, item: Id, pos: i64) {
    let r = w
        .send(get(path).method(Method::POST).token(token).json(
            json!({"ItemId": item.to_string(), "PositionTicks": pos, "IsPaused": false,
                    "PlayMethod": "DirectPlay", "CanSeek": true}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{path}");
}

async fn resume(w: &World, token: &str, uid: &str) -> Vec<Value> {
    let r = w
        .send(get(&format!("/UserItems/Resume?userId={uid}")).token(token))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()["Items"].as_array().unwrap().clone()
}

#[tokio::test]
async fn resume_carries_position_runtime_and_percentage() {
    let w = world();
    set_duration(&w, file_of(&w, w.movie), 120);
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    report(&w, &token, "/Sessions/Playing", w.movie, 0).await;
    report(&w, &token, "/Sessions/Playing/Progress", w.movie, 60 * MIN).await;
    // progress alone is enough: the item is resumable, with a bar
    let items = resume(&w, &token, &uid).await;
    assert_eq!(items.len(), 1);
    let it = &items[0];
    assert_eq!(it["Id"], w.movie.to_string());
    assert_eq!(it["RunTimeTicks"], 120 * MIN, "runtime from the probe");
    let d = &it["UserData"];
    assert_eq!(d["PlaybackPositionTicks"], 60 * MIN);
    assert_eq!(d["PlayedPercentage"].as_f64().unwrap(), 50.0);
    assert_eq!(d["Played"], false);
    assert!(d["LastPlayedDate"].is_string());
    // same on the single item and the legacy list route
    let r = w
        .send(get(&format!("/Items/{}?userId={uid}", w.movie)).token(&token))
        .await;
    assert_eq!(r.json()["RunTimeTicks"], 120 * MIN);
    assert_eq!(r.json()["UserData"]["PlayedPercentage"], 50.0);
    let r = w
        .send(get(&format!("/Users/{uid}/Items/Resume")).token(&token))
        .await;
    assert_eq!(
        r.json()["Items"][0]["UserData"]["PlaybackPositionTicks"],
        60 * MIN
    );
    // stopped at 60 min keeps the position
    report(&w, &token, "/Sessions/Playing/Stopped", w.movie, 61 * MIN).await;
    let items = resume(&w, &token, &uid).await;
    assert_eq!(items[0]["UserData"]["PlaybackPositionTicks"], 61 * MIN);
}

#[tokio::test]
async fn stop_applies_the_5_and_90_percent_rules() {
    let w = world();
    set_duration(&w, file_of(&w, w.movie), 100);
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    // below 5 %: reset, not resumable
    report(&w, &token, "/Sessions/Playing/Stopped", w.movie, 4 * MIN).await;
    assert!(resume(&w, &token, &uid).await.is_empty());
    // at 50 %: resumable
    report(&w, &token, "/Sessions/Playing/Stopped", w.movie, 50 * MIN).await;
    assert_eq!(resume(&w, &token, &uid).await.len(), 1);
    // above 90 %: played, position cleared, gone from the list
    report(&w, &token, "/Sessions/Playing/Stopped", w.movie, 95 * MIN).await;
    assert!(resume(&w, &token, &uid).await.is_empty());
    let r = w
        .send(get(&format!("/Items/{}?userId={uid}", w.movie)).token(&token))
        .await;
    let d = &r.json()["UserData"];
    assert_eq!(d["Played"], true);
    assert_eq!(d["PlaybackPositionTicks"], 0);
    assert_eq!(d["PlayCount"], 1);
}

#[tokio::test]
async fn episode_resume_has_series_fields_and_next_up_follows_played() {
    let w = world();
    set_duration(&w, file_of(&w, w.ep1), 40);
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    report(&w, &token, "/Sessions/Playing/Progress", w.ep1, 20 * MIN).await;
    let items = resume(&w, &token, &uid).await;
    let e = &items[0];
    assert_eq!(e["Type"], "Episode");
    assert_eq!(e["SeriesName"], "Show");
    assert_eq!(e["SeriesId"], w.series.to_string());
    assert_eq!(e["SeasonId"], w.season1.to_string());
    assert_eq!(e["RunTimeTicks"], 40 * MIN);
    assert_eq!(e["UserData"]["PlayedPercentage"], 50.0);
    // finished: next up is the second episode, resume list empty
    report(&w, &token, "/Sessions/Playing/Stopped", w.ep1, 39 * MIN).await;
    assert!(resume(&w, &token, &uid).await.is_empty());
    let r = w
        .send(get(&format!("/Shows/NextUp?userId={uid}")).token(&token))
        .await;
    assert_eq!(r.json()["Items"][0]["Id"], w.ep2.to_string());
}

#[tokio::test]
async fn resume_is_ordered_by_last_played_and_per_user() {
    let w = world();
    set_duration(&w, file_of(&w, w.movie), 100);
    set_duration(&w, file_of(&w, w.ep1), 100);
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    report(&w, &token, "/Sessions/Playing/Progress", w.movie, 30 * MIN).await;
    w.clock
        .fetch_add(5_000, std::sync::atomic::Ordering::SeqCst);
    report(&w, &token, "/Sessions/Playing/Progress", w.ep1, 30 * MIN).await;
    let ids: Vec<String> = resume(&w, &token, &uid)
        .await
        .iter()
        .map(|i| i["Id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, [w.ep1.to_string(), w.movie.to_string()]);
    // another user has nothing in progress
    let bob = w.login("bob").await;
    assert!(resume(&w, &bob, &w.bob.to_string()).await.is_empty());
}
