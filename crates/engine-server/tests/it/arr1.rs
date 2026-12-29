//! ARR-1 on a real server and scanner: `Library/Series/Updated?tvdbId=` and
//! `Library/Movies/Updated?tmdbId=` scan only the folder of the title with that id, and the
//! connected app's `Library/Media/Updated` path gets in within seconds without a full scan.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_domain::Id;
use engine_server::{Config, LibraryScanner, ScannerFactory, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The real scanner without its folder watcher, so only the calls under test can find new files.
pub(super) struct NoWatch(std::sync::Arc<dyn LibraryScanner>);

impl LibraryScanner for NoWatch {
    fn scan_all(&self) {
        self.0.scan_all();
    }
    fn scan_library(&self, id: Id) {
        self.0.scan_library(id);
    }
    fn scan_paths(&self, paths: &[std::path::PathBuf]) {
        self.0.scan_paths(paths);
    }
    fn scan_paths_ready(&self, paths: &[std::path::PathBuf]) {
        self.0.scan_paths_ready(paths);
    }
    fn watch(&self) -> Box<dyn std::any::Any + Send> {
        Box::new(())
    }
}

pub(super) fn no_watch_scanner() -> ScannerFactory {
    let real = default_scanner();
    Box::new(move |store, cfg, events| {
        std::sync::Arc::new(NoWatch(real(store, cfg, events))) as std::sync::Arc<dyn LibraryScanner>
    })
}

pub(super) fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

pub(super) fn clip(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=160x120:rate=10",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .args(["-c:a", "aac", "-shortest"])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

pub(super) async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-emby-token", token);
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub(super) async fn login(app: &Router) -> String {
    let auth = r#"MediaBrowser Client="T", Device="M", DeviceId="d-alice", Version="1""#;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header("authorization", auth)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"Username": "alice", "Pw": "correct horse"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&b).unwrap()["AccessToken"]
        .as_str()
        .unwrap()
        .to_owned()
}

pub(super) async fn titles(app: &Router, t: &str, kind: &str) -> Vec<String> {
    let (_, v) = call(
        app,
        Method::GET,
        &format!("/Items?Recursive=true&IncludeItemTypes={kind}"),
        t,
        None,
    )
    .await;
    let mut out: Vec<String> = v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect();
    out.sort();
    out
}

pub(super) async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    let t = Instant::now();
    while !ok().await {
        assert!(t.elapsed() < Duration::from_secs(30), "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn updated_by_provider_id_scans_only_that_title_folder() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    // Canonical: a symlinked temp dir (macOS /var) would put the path outside the library roots.
    let canon = std::fs::canonicalize(tmp.path()).unwrap();
    let r = canon.as_path();
    let m = r.join("media");
    clip(&m.join("Movies/Alpha (2020) [tmdbid-111]/Alpha (2020) [tmdbid-111].mkv"));
    clip(&m.join("TV/Show [tvdbid-333]/Season 01/Show S01E01.mkv"));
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
    assert_eq!(titles(rt, &t, "Episode").await.len(), 1);

    // Two new files: one inside the show's folder, one in a folder nobody named.
    clip(&m.join("TV/Show [tvdbid-333]/Season 01/Show S01E02.mkv"));
    clip(&m.join("TV/Other Show/Season 01/Other Show S01E01.mkv"));
    // An unknown id does nothing at all.
    let (st, _) = call(
        rt,
        Method::POST,
        "/Library/Series/Updated?tvdbId=999",
        &t,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(
        rt,
        Method::POST,
        "/Library/Series/Updated?tvdbId=333",
        &t,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until("the new episode shows up", async || {
        titles(rt, &t, "Episode").await.len() == 2
    })
    .await;
    // Targeted: the other show is still unknown (a full scan would have found it).
    assert!(
        titles(rt, &t, "Series")
            .await
            .iter()
            .all(|n| n != "Other Show"),
        "no full scan"
    );

    // Movies by TMDB id: same, for the movie's folder.
    clip(&m.join("Movies/Alpha (2020) [tmdbid-111]/Alpha (2020) [tmdbid-111] - extra.mkv"));
    clip(&m.join("Movies/Gamma (2022)/Gamma (2022).mkv"));
    let (st, _) = call(
        rt,
        Method::POST,
        "/Library/Movies/Updated?tmdbId=111",
        &t,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        titles(rt, &t, "Movie").await.iter().all(|n| n != "Gamma"),
        "no full scan"
    );

    // The path call (Radarr/Sonarr "Connect") brings the unnamed folder in, still targeted.
    let p = m.join("Movies/Gamma (2022)").display().to_string();
    let (st, _) = call(
        rt,
        Method::POST,
        "/Library/Media/Updated",
        &t,
        Some(json!({"Updates": [{"Path": p, "UpdateType": "Created"}]})),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until("Gamma shows up", async || {
        titles(rt, &t, "Movie").await.iter().any(|n| n == "Gamma")
    })
    .await;
    assert!(
        titles(rt, &t, "Series")
            .await
            .iter()
            .all(|n| n != "Other Show"),
        "still no full scan"
    );
    app.close();
}

/// The beta hides some features behind the "Advanced" switch; the tests of those features turn it on.
pub(super) fn advanced_on(app: &engine_server::App) {
    app.core
        .as_ref()
        .expect("a core")
        .settings()
        .set_bool(engine_core::settings::Key::AdvancedFeatures, true, 0)
        .unwrap();
}
