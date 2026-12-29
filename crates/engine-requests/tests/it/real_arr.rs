//! Against REAL Radarr and Sonarr (containers). Ignored by default; run by hand with
//! `ARR_RADARR_URL`, `ARR_RADARR_KEY`, `ARR_SONARR_URL`, `ARR_SONARR_KEY`, `ARR_RADARR_ROOT`,
//! `ARR_SONARR_ROOT` set: `cargo test -p engine-requests --test real_arr -- --ignored --nocapture`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::Id;
use engine_domain::requests::{ArrKind, ArrService};
use engine_requests::arr::{AddMovie, AddSeries, ArrApi, ArrConnector, HttpConnector};

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("set {k}"))
}

fn connect(kind: ArrKind, url: &str, key: &str) -> Box<dyn ArrApi> {
    let svc = ArrService {
        id: Id::from_bytes([1; 16]),
        kind,
        name: "real".into(),
        url: url.into(),
        api_key_enc: None,
        profile_id: None,
        root_folder: None,
        is_4k: false,
        is_default: false,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: Default::default(),
    };
    HttpConnector.connect(&svc, key).unwrap()
}

#[tokio::test]
#[ignore = "needs real Radarr and Sonarr containers"]
async fn radarr_adds_a_movie_and_adding_twice_is_the_same_movie() {
    let api = connect(
        ArrKind::Radarr,
        &env("ARR_RADARR_URL"),
        &env("ARR_RADARR_KEY"),
    );
    let st = api.status().await.unwrap();
    println!("radarr status {st:?}");
    let profiles = api.profiles().await.unwrap();
    println!("profiles {}", profiles.len());
    let add = AddMovie {
        tmdb_id: 27205,
        title: "Inception".into(),
        year: Some(2010),
        profile_id: profiles[0].id,
        root_folder: env("ARR_RADARR_ROOT"),
        tags: vec![],
        minimum_availability: "released".into(),
        user_tag: None,
    };
    let id = api.add_movie(&add).await.unwrap();
    println!("radarr movie id {id}");
    assert_eq!(api.add_movie(&add).await.unwrap(), id);
}

#[tokio::test]
#[ignore = "needs real Radarr and Sonarr containers"]
async fn sonarr_adds_a_series_with_chosen_seasons() {
    let api = connect(
        ArrKind::Sonarr,
        &env("ARR_SONARR_URL"),
        &env("ARR_SONARR_KEY"),
    );
    let st = api.status().await.unwrap();
    println!("sonarr status {st:?}");
    let profiles = api.profiles().await.unwrap();
    let add = AddSeries {
        tvdb_id: 81189,
        title: "Breaking Bad".into(),
        profile_id: profiles[0].id,
        root_folder: env("ARR_SONARR_ROOT"),
        tags: vec![],
        series_type: "standard".into(),
        seasons: vec![1],
        language_profile_id: None,
        season_folder: true,
        monitor_new_seasons: true,
        user_tag: None,
    };
    let id = api.add_series(&add).await.unwrap();
    println!("sonarr series id {id}");
    assert_eq!(api.add_series(&add).await.unwrap(), id);
}
