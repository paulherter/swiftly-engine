//! WP-P1: Resume / NextUp rules as Jellyfin applies them (`UserDataManager.UpdatePlayState`,
//! `TVSeriesManager.GetNextUp`), encoded as fixtures: progress reports at 10/50/95 %, a season
//! with a missing episode, `nextUpDateCutoff`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::*;
use serde_json::{Value, json};

const MIN: i64 = 60 * 10_000_000;

fn set_duration(w: &World, item: Id, minutes: i64) {
    let file = ItemRepo::by_id(&w.repos, item).unwrap().unwrap().files[0].id;
    let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    i.duration_ms = Some(minutes * 60_000);
    FileRepo::set_probe(&w.repos, file, i).unwrap();
}

async fn send(w: &World, t: &str, path: &str, item: Id, pos: i64) {
    let r = w
        .send(get(path).method(Method::POST).token(t).json(
            json!({"ItemId": item.to_string(), "PositionTicks": pos, "IsPaused": false,
                    "PlayMethod": "DirectPlay", "CanSeek": true}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{path}");
}

async fn list(w: &World, t: &str, uri: &str) -> Vec<Value> {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}");
    r.json()["Items"].as_array().unwrap().clone()
}

async fn user_data(w: &World, t: &str, item: Id) -> Value {
    let r = w
        .send(get(&format!("/Items/{item}?userId={}", w.alice)).token(t))
        .await;
    r.json()["UserData"].clone()
}

#[tokio::test]
async fn progress_reports_follow_the_5_and_90_percent_rules() {
    let w = world();
    set_duration(&w, w.movie, 100);
    let t = w.login("alice").await;
    let uid = w.alice;
    let resume = format!("/UserItems/Resume?userId={uid}");
    // 10 %: resumable with the position
    send(&w, &t, "/Sessions/Playing/Progress", w.movie, 10 * MIN).await;
    let d = user_data(&w, &t, w.movie).await;
    assert_eq!(d["PlaybackPositionTicks"], 10 * MIN);
    assert_eq!(d["Played"], false);
    assert_eq!(list(&w, &t, &resume).await.len(), 1);
    // 50 %: same
    send(&w, &t, "/Sessions/Playing/Progress", w.movie, 50 * MIN).await;
    assert_eq!(user_data(&w, &t, w.movie).await["PlayedPercentage"], 50.0);
    // 95 %: Jellyfin runs UpdatePlayState on progress too: played, position cleared
    send(&w, &t, "/Sessions/Playing/Progress", w.movie, 95 * MIN).await;
    let d = user_data(&w, &t, w.movie).await;
    assert_eq!(d["Played"], true);
    assert_eq!(d["PlaybackPositionTicks"], 0);
    assert!(list(&w, &t, &resume).await.is_empty());
}

#[tokio::test]
async fn first_five_percent_keeps_no_resume_point() {
    let w = world();
    set_duration(&w, w.movie, 100);
    let t = w.login("alice").await;
    send(&w, &t, "/Sessions/Playing/Progress", w.movie, 4 * MIN).await;
    assert_eq!(user_data(&w, &t, w.movie).await["PlaybackPositionTicks"], 0);
    // exactly 5 % and exactly 90 % are still resume points (Jellyfin: strict < and >)
    send(&w, &t, "/Sessions/Playing/Progress", w.movie, 5 * MIN).await;
    assert_eq!(
        user_data(&w, &t, w.movie).await["PlaybackPositionTicks"],
        5 * MIN
    );
    send(&w, &t, "/Sessions/Playing/Stopped", w.movie, 90 * MIN).await;
    let d = user_data(&w, &t, w.movie).await;
    assert_eq!(d["PlaybackPositionTicks"], 90 * MIN);
    assert_eq!(d["Played"], false);
}

fn ep(l: Id, season_id: usize, title: &str, e: u32) -> ItemUpsert {
    ItemUpsert {
        library: l,
        kind: ItemKind::Episode,
        parent: Some(ParentRef::InBatch(season_id)),
        existing: None,
        logical_key: format!("p1:{title}"),
        content_key: format!("p1:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2024),
        premiere_at: None,
        numbers: Some(Numbers {
            season: Some(1),
            episode: Some(e),
            ..Numbers::default()
        }),
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

/// A season 1 with episodes 1, 2 and 4 (3 is missing). Returns the ids of the three episodes.
fn gap_show(w: &World) -> (Id, [Id; 3]) {
    let l = w.lib_shows;
    let mut series = ep(l, 0, "Gap", 0);
    series.kind = ItemKind::Series;
    series.parent = None;
    series.numbers = None;
    let mut season = ep(l, 0, "Gap S1", 0);
    season.kind = ItemKind::Season;
    season.parent = Some(ParentRef::InBatch(0));
    season.numbers = Some(Numbers {
        season: Some(1),
        ..Numbers::default()
    });
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            series,
            season,
            ep(l, 1, "G1", 1),
            ep(l, 1, "G2", 2),
            ep(l, 1, "G4", 4),
        ],
    )
    .unwrap();
    (ids[0], [ids[2], ids[3], ids[4]])
}

async fn mark_played(w: &World, t: &str, item: Id) {
    let r = w
        .send(
            get(&format!("/Users/{}/PlayedItems/{item}", w.alice))
                .method(Method::POST)
                .token(t),
        )
        .await;
    assert!(r.status.is_success());
    w.clock
        .fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
}

#[tokio::test]
async fn next_up_steps_over_a_missing_episode() {
    let w = world();
    let (series, [g1, g2, g4]) = gap_show(&w);
    let t = w.login("alice").await;
    let uri = format!("/Shows/NextUp?userId={}&seriesId={series}", w.alice);
    // nothing played, asked for this series: its first episode
    assert_eq!(list(&w, &t, &uri).await[0]["Id"], g1.to_string());
    mark_played(&w, &t, g1).await;
    assert_eq!(list(&w, &t, &uri).await[0]["Id"], g2.to_string());
    mark_played(&w, &t, g2).await;
    // S1E3 does not exist: the next one is S1E4
    assert_eq!(list(&w, &t, &uri).await[0]["Id"], g4.to_string());
    mark_played(&w, &t, g4).await;
    assert!(list(&w, &t, &uri).await.is_empty(), "series is finished");
}

#[tokio::test]
async fn next_up_after_the_last_watched_even_when_an_earlier_one_was_skipped() {
    let w = world();
    let (_series, [g1, _g2, g4]) = gap_show(&w);
    let t = w.login("alice").await;
    // watched S1E4 only: Jellyfin offers the first unplayed AFTER the last watched, not S1E1
    mark_played(&w, &t, g4).await;
    let items = list(&w, &t, &format!("/Shows/NextUp?userId={}", w.alice)).await;
    assert!(items.iter().all(|i| i["Id"] != g1.to_string()), "{items:?}");
}

#[tokio::test]
async fn next_up_date_cutoff_drops_old_series() {
    let w = world();
    let (series, [g1, ..]) = gap_show(&w);
    let t = w.login("alice").await;
    mark_played(&w, &t, g1).await;
    let ids = |v: Vec<Value>| -> Vec<String> {
        v.iter()
            .map(|i| i["Id"].as_str().unwrap().to_owned())
            .collect()
    };
    let base = format!("/Shows/NextUp?userId={}", w.alice);
    let all = ids(list(&w, &t, &base).await);
    assert!(!all.is_empty());
    // a cutoff in the far future: everything was watched before it
    let none = list(
        &w,
        &t,
        &format!("{base}&nextUpDateCutoff=2099-01-01T00:00:00.0000000Z"),
    )
    .await;
    assert!(none.is_empty(), "{none:?}");
    // a cutoff long ago keeps it
    let some = list(
        &w,
        &t,
        &format!("{base}&nextUpDateCutoff=2000-01-01T00:00:00.0000000Z"),
    )
    .await;
    assert_eq!(ids(some), all);
    // asking for one series ignores the cutoff (Jellyfin: always the first episode)
    let one = list(
        &w,
        &t,
        &format!("{base}&seriesId={series}&nextUpDateCutoff=2099-01-01T00:00:00Z"),
    )
    .await;
    assert_eq!(one.len(), 1);
}

#[tokio::test]
async fn next_up_does_not_offer_a_deleted_episode() {
    let w = world();
    let (_series, [g1, g2, g4]) = gap_show(&w);
    let t = w.login("alice").await;
    let uri = format!("/Shows/NextUp?userId={}", w.alice);
    mark_played(&w, &t, g1).await;
    assert_eq!(list(&w, &t, &uri).await[0]["Id"], g2.to_string());
    // The clock stands still, so only the change of the library can end the kept answer.
    ItemRepo::mark_missing(&w.repos, &[g2], 5).unwrap();
    engine_domain::EventSink::emit(
        w.core.hub(),
        Event::LibraryChanged {
            added: vec![],
            removed: vec![g2],
            updated: vec![],
        },
    );
    assert_eq!(list(&w, &t, &uri).await[0]["Id"], g4.to_string());
}
