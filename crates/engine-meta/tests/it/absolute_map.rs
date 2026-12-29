//! Absolute number to season/episode: TMDB type 2 group, fallback to season counts.
//! Recorded-shape JSON through `MockTransport`; no network, no key.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_meta::TmdbClient;
use engine_meta::absolute::{AbsoluteMap, MapSource, pick_absolute_group};
use serde_json::json;
use swiftly_net::redact::Secret;
use swiftly_net::{ErrorKind, MockTransport};

fn client(m: MockTransport) -> TmdbClient<MockTransport> {
    TmdbClient::with_rate(m, Secret::new("eyJtest.key.0"), "en-US", "US", 1000)
}

fn tv_details() -> String {
    json!({"id": 7, "name": "Show", "seasons": [
        {"season_number": 0, "episode_count": 3},
        {"season_number": 2, "episode_count": 2},
        {"season_number": 1, "episode_count": 3},
    ]})
    .to_string()
}

fn groups_list() -> String {
    json!({"id": 7, "results": [
        {"id": "aaa111", "name": "DVD", "type": 3, "episode_count": 99},
        {"id": "bbb222", "name": "Absolute", "type": 2, "episode_count": 5},
        {"id": "ccc333", "name": "Small abs", "type": 2, "episode_count": 2},
    ]})
    .to_string()
}

/// Two groups, listed out of order, with the order field set and a special in the way.
fn group_detail() -> String {
    json!({"id": "bbb222", "type": 2, "groups": [
        {"id": "g2", "name": "Part 2", "order": 2, "episodes": [
            {"season_number": 2, "episode_number": 1, "order": 1},
            {"season_number": 2, "episode_number": 0, "order": 0},
        ]},
        {"id": "g1", "name": "Part 1", "order": 1, "episodes": [
            {"season_number": 1, "episode_number": 1, "order": 0},
            {"season_number": 0, "episode_number": 1, "order": 1},
            {"season_number": 1, "episode_number": 2, "order": 2},
        ]},
    ]})
    .to_string()
}

#[test]
fn counts_run_through_seasons_and_skip_season_zero() {
    let m = AbsoluteMap::from_season_counts(&[(2, 2), (0, 5), (1, 3)]);
    assert_eq!(m.source(), MapSource::Counts);
    assert_eq!(m.len(), 5);
    let got: Vec<_> = (1..=5).map(|n| m.lookup(n).unwrap()).collect();
    assert_eq!(got, [(1, 1), (1, 2), (1, 3), (2, 1), (2, 2)]);
    assert_eq!(m.lookup(0), None);
    assert_eq!(m.lookup(6), None);
}

#[test]
fn counts_from_a_lying_episode_count_stay_small() {
    // TMDB data decides the size of the map: a season with billions of episodes must not fill
    // the memory, the map stops at the cap and the earlier seasons still work.
    let m = AbsoluteMap::from_season_counts(&[(1, 3), (2, u32::MAX), (3, 2)]);
    assert_eq!(m.lookup(1), Some((1, 1)));
    assert_eq!(m.lookup(4), Some((2, 1)));
    assert_eq!(m.len(), AbsoluteMap::MAX_ENTRIES);
    assert_eq!(m.lookup(u32::MAX), None);
}

#[test]
fn counts_skip_empty_seasons() {
    let m = AbsoluteMap::from_season_counts(&[(1, 0), (2, 1), (3, 1)]);
    assert_eq!(m.lookup(1), Some((2, 1)));
    assert_eq!(m.lookup(2), Some((3, 1)));
}

#[test]
fn group_orders_groups_and_episodes_and_skips_specials() {
    let v: serde_json::Value = serde_json::from_str(&group_detail()).unwrap();
    let m = AbsoluteMap::from_group(&v).unwrap();
    assert_eq!(m.source(), MapSource::Group);
    let got: Vec<_> = (1..=m.len() as u32).map(|n| m.lookup(n).unwrap()).collect();
    // Season 2 episode 0 is a real number in TMDB's own order and stays.
    assert_eq!(got, [(1, 1), (1, 2), (2, 0), (2, 1)]);
}

#[test]
fn group_must_say_type_two() {
    let mut v: serde_json::Value = serde_json::from_str(&group_detail()).unwrap();
    v["type"] = json!(3);
    assert!(AbsoluteMap::from_group(&v).is_none());
    v["type"] = json!(2);
    v["groups"] = json!([]);
    assert!(AbsoluteMap::from_group(&v).is_none());
}

#[test]
fn picks_the_biggest_type_two_group() {
    let v: serde_json::Value = serde_json::from_str(&groups_list()).unwrap();
    assert_eq!(pick_absolute_group(&v).as_deref(), Some("bbb222"));
    assert_eq!(pick_absolute_group(&json!({"results": []})), None);
    // An id that is not plain letters and digits never goes into a URL path.
    let bad = json!({"results": [{"id": "../x", "type": 2, "episode_count": 1}]});
    assert_eq!(pick_absolute_group(&bad), None);
}

#[tokio::test]
async fn client_uses_the_absolute_group() {
    let m = MockTransport::new()
        .route("/tv/7/episode_groups", 200, &groups_list())
        .route("/tv/episode_group/bbb222", 200, &group_detail())
        .route("/tv/7", 200, &tv_details());
    let map = client(m).absolute_map(7).await.unwrap();
    assert_eq!(map.source(), MapSource::Group);
    assert_eq!(map.lookup(1), Some((1, 1)));
}

#[tokio::test]
async fn client_falls_back_without_an_absolute_group() {
    let only_dvd =
        json!({"results": [{"id": "aaa111", "type": 3, "episode_count": 9}]}).to_string();
    let m = MockTransport::new()
        .route("/tv/7/episode_groups", 200, &only_dvd)
        .route("/tv/7", 200, &tv_details());
    let map = client(m).absolute_map(7).await.unwrap();
    assert_eq!(map.source(), MapSource::Counts);
    assert_eq!(map.lookup(4), Some((2, 1)));
}

#[tokio::test]
async fn client_falls_back_when_the_group_is_not_type_two_or_missing() {
    // The list says type 2 but the group answer does not: the response wins.
    let wrong = json!({"id": "bbb222", "type": 3, "groups": [
        {"order": 1, "episodes": [{"season_number": 1, "episode_number": 1, "order": 0}]}
    ]})
    .to_string();
    let m = MockTransport::new()
        .route("/tv/7/episode_groups", 200, &groups_list())
        .route("/tv/episode_group/bbb222", 200, &wrong)
        .route("/tv/7", 200, &tv_details());
    assert_eq!(
        client(m).absolute_map(7).await.unwrap().source(),
        MapSource::Counts
    );
    let m = MockTransport::new()
        .route("/tv/7/episode_groups", 404, "{}")
        .route("/tv/7", 200, &tv_details());
    assert_eq!(
        client(m).absolute_map(7).await.unwrap().source(),
        MapSource::Counts
    );
}

#[tokio::test]
async fn client_passes_a_network_error_on() {
    let m = MockTransport::new()
        .route_error("/tv/7/episode_groups", ErrorKind::Network { code: -1001 });
    assert!(client(m).absolute_map(7).await.is_err());
}
