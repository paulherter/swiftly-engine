//! INSTANT-1 on a real server and scanner: a Radarr or Sonarr webhook brings a finished file
//! into the library within seconds, a wrong secret is refused, and a rename keeps the item id.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use axum::Router;
use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key};
use serde_json::{Value, json};

use super::arr1::{call, clip, have_ffmpeg, login, no_watch_scanner, titles, until};

async fn v1(
    app: &Router,
    method: Method,
    uri: &str,
    t: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (st, b) = super::livetv::raw(app, method, uri, Some(t), body).await;
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn hook(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let (st, b) = super::livetv::raw(app, Method::POST, uri, None, Some(body)).await;
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn episode_ids(app: &Router, t: &str) -> Vec<String> {
    let (_, v) = call(
        app,
        Method::GET,
        "/Items?Recursive=true&IncludeItemTypes=Episode",
        t,
        None,
    )
    .await;
    let mut ids: Vec<String> = v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn radarr_and_sonarr_webhooks_bring_files_in_at_once() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let canon = std::fs::canonicalize(tmp.path()).unwrap();
    let r = canon.as_path();
    let m = r.join("media");
    clip(&m.join("Movies/Alpha (2020)/Alpha (2020).mkv"));
    clip(&m.join("TV/Show/Season 01/Show S01E01.mkv"));
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: m.clone(),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    // No folder watcher: only the webhook can find the new files.
    let app = boot_with_key(&cfg, no_watch_scanner(), None);
    let t0 = Instant::now();
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "scan did not finish"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let rt = &app.router;
    let t = login(rt).await;

    // The address with the secret, and the path map from Radarr's folder to ours.
    let (st, info) = v1(rt, Method::GET, "/swiftly/v1/admin/hooks", &t, None).await;
    assert_eq!(st, StatusCode::OK, "{info}");
    let radarr = info["urls"]["radarr"].as_str().unwrap().to_owned();
    let sonarr = info["urls"]["sonarr"].as_str().unwrap().to_owned();
    let (st, _) = v1(
        rt,
        Method::PUT,
        "/swiftly/v1/admin/hooks",
        &t,
        Some(json!({"pathMaps": [{"from": "/movies", "to": m.join("Movies").display().to_string()}]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // A wrong secret is refused; so is a non-admin-less call without any secret part.
    let bad = radarr.replace(radarr.rsplit('/').next().unwrap(), &"0".repeat(64));
    let (st, _) = hook(rt, &bad, json!({"eventType": "Test"})).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, b) = hook(rt, &radarr, json!({"eventType": "Test"})).await;
    assert_eq!(st, StatusCode::OK, "{b}");

    // Radarr imported a movie: visible in under 3 seconds, no folder watcher, no full scan.
    clip(&m.join("Movies/Gamma (2022)/Gamma (2022).mkv"));
    clip(&m.join("Movies/Unreported (2021)/Unreported (2021).mkv"));
    let started = Instant::now();
    let (st, b) = hook(
        rt,
        &radarr,
        json!({"eventType": "Download", "movie": {"folderPath": "/movies/Gamma (2022)"},
            "movieFile": {"path": "/movies/Gamma (2022)/Gamma (2022).mkv"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["accepted"], 1);
    until("Gamma shows up", async || {
        titles(rt, &t, "Movie").await.iter().any(|n| n == "Gamma")
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    assert!(
        titles(rt, &t, "Movie")
            .await
            .iter()
            .all(|n| n != "Unreported"),
        "only the reported file was scanned"
    );

    // Grab and unknown events change nothing.
    let (st, b) = hook(rt, &radarr, json!({"eventType": "Grab", "movie": {}})).await;
    assert_eq!((st, b["accepted"].as_i64()), (StatusCode::OK, Some(0)));

    // Sonarr renames an episode (no path map: its folder is found by name): same item id.
    let before = episode_ids(rt, &t).await;
    assert_eq!(before.len(), 1);
    let old = m.join("TV/Show/Season 01/Show S01E01.mkv");
    let new = m.join("TV/Show/Season 01/Show S01E01 - Pilot [WEBDL-1080p].mkv");
    std::fs::rename(&old, &new).unwrap();
    let (st, b) = hook(
        rt,
        &sonarr,
        json!({"eventType": "Rename", "series": {"path": "/tv/Show"},
            "renamedEpisodeFiles": [{"previousPath": "/tv/Show/Season 01/Show S01E01.mkv",
                "path": "/tv/Show/Season 01/Show S01E01 - Pilot [WEBDL-1080p].mkv"}]}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    until("the renamed file is known", async || {
        let (_, v) = call(
            rt,
            Method::GET,
            "/Items?Recursive=true&IncludeItemTypes=Episode&Fields=Path",
            &t,
            None,
        )
        .await;
        v["Items"][0]["Path"]
            .as_str()
            .is_some_and(|p| p.contains("Pilot"))
    })
    .await;
    assert_eq!(
        before,
        episode_ids(rt, &t).await,
        "same id after the rename"
    );
    app.close();
}

/// WP-3 (Swiftly Wish): the Radarr import hook closes the open request for that movie at once,
/// with no 30 s loop running; a movie whose files lie outside every library closes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_radarr_download_hook_makes_the_matching_request_available() {
    use engine_domain::requests::{Request, RequestKind, RequestRepo, RequestState};
    use engine_domain::{Id, UserRepo};

    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let canon = std::fs::canonicalize(tmp.path()).unwrap();
    let r = canon.as_path();
    let m = r.join("media");
    clip(&m.join("Movies/Alpha (2020)/Alpha (2020).mkv"));
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: m.clone(),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot_with_key(&cfg, no_watch_scanner(), None);
    let t0 = Instant::now();
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "scan did not finish"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let rt = &app.router;
    let t = login(rt).await;
    let (_, info) = v1(rt, Method::GET, "/swiftly/v1/admin/hooks", &t, None).await;
    assert!(info["lastCall"].is_null(), "no call yet: {info}");
    let radarr = info["urls"]["radarr"].as_str().unwrap().to_owned();
    let (st, _) = v1(
        rt,
        Method::PUT,
        "/swiftly/v1/admin/hooks",
        &t,
        Some(json!({"pathMaps": [{"from": "/movies", "to": m.join("Movies").display().to_string()}]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let store = app.store().unwrap().clone();
    let owner = UserRepo::by_name(&store, "alice").unwrap().unwrap().id;
    let mk = |n: u8, tmdb: i64| Request {
        id: Id::from_bytes([n; 16]),
        user_id: owner,
        kind: RequestKind::Movie,
        is_4k: false,
        tmdb_id: Some(tmdb),
        tvdb_id: None,
        title: format!("Movie {tmdb}"),
        year: Some(2022),
        poster: None,
        state: RequestState::Processing,
        approved_by: Some(owner),
        arr_service_id: None,
        arr_id: Some(42),
        profile_id: None,
        root_folder: None,
        tags: vec![],
        series_type: None,
        language_profile_id: None,
        progress: Some(40),
        created_at: 1,
        updated_at: 1,
        error: None,
        seasons: vec![],
    };
    let (gamma, delta) = (mk(7, 777), mk(8, 888));
    RequestRepo::insert(&store, &gamma).unwrap();
    RequestRepo::insert(&store, &delta).unwrap();

    clip(&m.join("Movies/Gamma (2022)/Gamma (2022).mkv"));
    let started = Instant::now();
    let (st, b) = hook(
        rt,
        &radarr,
        json!({"eventType": "Download", "movie": {"id": 42, "tmdbId": 777, "folderPath": "/movies/Gamma (2022)"},
            "movieFile": {"path": "/movies/Gamma (2022)/Gamma (2022).mkv"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["accepted"], 1);
    // The request is closed by the call itself: no loop is running in this test.
    let got = RequestRepo::get(&store, gamma.id).unwrap();
    assert_eq!(
        got.state,
        RequestState::Available,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(got.progress, None);
    assert_eq!(
        RequestRepo::get(&store, delta.id).unwrap().state,
        RequestState::Processing,
        "another movie stays open"
    );

    // Files outside every library: Radarr's import does not prove the engine can play it.
    let (st, b) = hook(
        rt,
        &radarr,
        json!({"eventType": "Download", "movie": {"id": 43, "tmdbId": 888, "folderPath": "/elsewhere/Delta"},
            "movieFile": {"path": "/elsewhere/Delta/Delta.mkv"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["accepted"], 0);
    assert_eq!(
        RequestRepo::get(&store, delta.id).unwrap().state,
        RequestState::Processing
    );

    // The settings show the last call.
    let (_, info) = v1(rt, Method::GET, "/swiftly/v1/admin/hooks", &t, None).await;
    assert_eq!(info["lastCall"]["app"], "radarr");
    assert_eq!(info["lastCall"]["event"], "Download");
    assert!(info["lastCall"]["at"].as_i64().unwrap() > 0);
    app.close();
}
