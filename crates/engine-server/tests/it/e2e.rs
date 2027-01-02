//! In-process server on a temp dir with a small real library (ffmpeg test clips), scanned by the
//! real scanner: login over v1 and over Jellyfin, views, items, sync, stream with Range, setup.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_server::{App, Config, boot, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

fn clip(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=320x240:rate=15",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg failed");
}

struct Site {
    _tmp: tempfile::TempDir,
    cfg: Config,
}

fn site(admin: bool) -> Site {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    clip(&r.join("media/Movies/Big Test (2020)/Big Test (2020).mkv"));
    clip(&r.join("media/TV/Test Show/Season 01/Test Show S01E01.mkv"));
    clip(&r.join("media/TV/Test Show/Season 01/Test Show S01E02.mkv"));
    std::fs::create_dir_all(r.join("media/.hidden")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: admin.then(|| "alice".into()),
        admin_password: admin.then(|| "correct horse".into()),
        ..Config::default()
    };
    Site { _tmp: tmp, cfg }
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
    peer: Option<IpAddr>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = b.body(body).unwrap();
    if let Some(ip) = peer {
        req.extensions_mut()
            .insert(engine_api_swiftly::TestPeer(ip));
    }
    let res = app.clone().oneshot(req).await.unwrap();
    let (st, h) = (res.status(), res.headers().clone());
    (
        st,
        h,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

fn js(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or(Value::Null)
}

async fn wait_scan(app: &App) {
    let t = Instant::now();
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        assert!(t.elapsed() < Duration::from_secs(60), "scan did not finish");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn library_is_found_scanned_and_played() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let s = site(true);
    let app = boot(&s.cfg, default_scanner());
    // Start time: everything but the scan is ready in under a second.
    eprintln!("boot took {:?}", app.boot_time);
    assert!(
        app.boot_time < Duration::from_secs(1),
        "boot took {:?}",
        app.boot_time
    );
    wait_scan(&app).await;
    let r = &app.router;

    // v1 login and system
    let (st, _, b) = call(r, Method::GET, "/swiftly/v1/system", &[], None, None).await;
    assert_eq!(st, StatusCode::OK);
    let sys = js(&b);
    assert_eq!(
        (sys["apiVersion"].as_str(), sys["setupRequired"].as_bool()),
        (Some("1.0"), Some(false))
    );
    assert_eq!(sys["product"].as_str(), Some("swiftly-engine"));
    // API-2: the final feature list; `openapi` proves the shipped build serves the document.
    let feats = sys["features"].as_array().expect("features");
    assert!(
        feats.iter().any(|f| f == "openapi") && feats.iter().any(|f| f == "play-plan-segments")
    );
    let (st, _, b) = call(r, Method::GET, "/swiftly/v1/openapi.json", &[], None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(js(&b)["paths"]["/playback/plan"]["post"].is_object());
    let (st, _, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "wrong"})),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(js(&b)["code"], "unauthorized");
    assert!(js(&b)["requestId"].as_str().is_some_and(|s| !s.is_empty()));
    let (st, _, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "correct horse", "deviceId": "d1"})),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token = js(&b)["token"].as_str().unwrap().to_owned();
    let bearer = format!("Bearer {token}");
    let h = [("authorization", bearer.as_str())];

    // libraries: two, hidden folder skipped, kinds guessed
    let (_, _, b) = call(r, Method::GET, "/swiftly/v1/libraries", &h, None, None).await;
    let libs = js(&b)["libraries"].as_array().cloned().unwrap();
    let kinds: Vec<_> = libs
        .iter()
        .map(|l| (l["name"].as_str().unwrap(), l["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(kinds, [("Movies", "movies"), ("TV", "shows")]);

    // items
    let (_, _, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/items?recursive=true&kind=movie&limit=500",
        &h,
        None,
        None,
    )
    .await;
    let page = js(&b);
    assert_eq!(page["total"], 1);
    let movie = page["items"][0].clone();
    assert_eq!(movie["title"], "Big Test");
    let (_, _, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/items?recursive=true&kind=episode&limit=1",
        &h,
        None,
        None,
    )
    .await;
    let p = js(&b);
    assert_eq!(
        (p["total"].as_u64(), p["items"].as_array().map(Vec::len)),
        (Some(2), Some(1))
    );
    let cur = p["nextCursor"].as_str().unwrap();
    let (_, _, b) = call(
        r,
        Method::GET,
        &format!("/swiftly/v1/items?recursive=true&kind=episode&limit=1&cursor={cur}"),
        &h,
        None,
        None,
    )
    .await;
    assert!(js(&b)["nextCursor"].is_null());
    let id = movie["id"].as_str().unwrap().to_owned();
    let (st, _, b) = call(
        r,
        Method::GET,
        &format!("/swiftly/v1/items/{id}"),
        &h,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(js(&b)["files"][0]["container"].as_str().is_some());
    let (st, _, _) = call(r, Method::GET, "/swiftly/v1/items", &[], None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // sync: first page has everything, an old cursor is 410
    let (st, _, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/sync?limit=1000",
        &h,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sync = js(&b);
    assert!(sync["changes"].as_array().unwrap().len() >= 4);
    let (st, _, b) = call(
        r,
        Method::GET,
        &format!(
            "/swiftly/v1/sync?cursor={}",
            sync["cursor"].as_str().unwrap()
        ),
        &h,
        None,
        None,
    )
    .await;
    assert_eq!(
        (st, js(&b)["hasMore"].as_bool()),
        (StatusCode::OK, Some(false))
    );
    let (st, _, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/sync?cursor=gffff.0.0",
        &h,
        None,
        None,
    )
    .await;
    assert_eq!(
        (st, js(&b)["code"].as_str()),
        (StatusCode::GONE, Some("cursor_expired"))
    );

    // admin scan
    let (st, _, _) = call(
        r,
        Method::POST,
        &format!(
            "/swiftly/v1/libraries/{}/scan",
            libs[0]["id"].as_str().unwrap()
        ),
        &h,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);

    // Jellyfin: login, views, items, stream with Range
    let auth = r#"MediaBrowser Client="Test", Device="Mac", DeviceId="jf1", Version="1""#;
    let (st, _, b) = call(
        r,
        Method::POST,
        "/Users/AuthenticateByName",
        &[("authorization", auth)],
        Some(json!({"Username": "alice", "Pw": "correct horse"})),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let jt = js(&b)["AccessToken"].as_str().unwrap().to_owned();
    let jh = [("x-emby-token", jt.as_str())];
    let (_, _, b) = call(r, Method::GET, "/UserViews", &jh, None, None).await;
    assert_eq!(js(&b)["Items"].as_array().unwrap().len(), 2);
    let (_, _, b) = call(
        r,
        Method::GET,
        "/Items?Recursive=true&IncludeItemTypes=Movie",
        &jh,
        None,
        None,
    )
    .await;
    assert_eq!(js(&b)["Items"].as_array().unwrap().len(), 1);
    let (st, hd, body) = call(
        r,
        Method::GET,
        &format!("/Videos/{id}/stream?static=true"),
        &[("x-emby-token", jt.as_str()), ("range", "bytes=0-99")],
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body.len(), 100);
    assert!(
        hd["content-range"]
            .to_str()
            .unwrap()
            .starts_with("bytes 0-99/")
    );
    assert_eq!(
        &body[..4],
        [0x1a, 0x45, 0xdf, 0xa3],
        "an mkv starts with the EBML magic"
    );
    let (_, hd, _) = call(r, Method::GET, "/health", &[], None, None).await;
    assert_eq!(hd["content-type"], "text/plain; charset=utf-8");
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_needs_the_token_from_everywhere_and_once() {
    if !have_ffmpeg() {
        return;
    }
    let s = site(false);
    let app = boot(&s.cfg, default_scanner());
    let r = &app.router;
    let (_, _, b) = call(r, Method::GET, "/swiftly/v1/system", &[], None, None).await;
    assert_eq!(js(&b)["setupRequired"], true);
    let body = || Some(json!({"username": "alice", "password": "long enough pw"}));
    let token = app
        .setup_token
        .clone()
        .expect("setup is open: there is a token");
    let th = [("x-swiftly-setup-token", &*token)];
    let remote: IpAddr = "8.8.8.8".parse().unwrap();
    let local: IpAddr = "192.168.1.20".parse().unwrap();
    // No token: refused from outside AND from the LAN.
    for peer in [remote, local, "127.0.0.1".parse().unwrap()] {
        let (st, _, _) = call(
            r,
            Method::POST,
            "/swiftly/v1/setup",
            &[],
            body(),
            Some(peer),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{peer}");
        let (st, _, _) = call(
            r,
            Method::POST,
            "/swiftly/v1/setup",
            &[("x-swiftly-setup-token", "wrong")],
            body(),
            Some(peer),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{peer} wrong token");
    }
    // too short a password (with the token)
    let (st, _, _) = call(
        r,
        Method::POST,
        "/swiftly/v1/setup",
        &th,
        Some(json!({"username": "alice", "password": "short"})),
        Some(local),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // The token file is there until setup is done.
    let file = engine_server::setup_token::path(&s.cfg.config_dir);
    assert!(file.exists());
    // LOCAL with the token: created and signed in
    let (st, _, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/setup",
        &th,
        body(),
        Some(local),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(js(&b)["user"]["isAdmin"], true);
    assert!(!file.exists(), "the token file is removed after setup");
    // afterwards the route is gone
    let (st, _, _) = call(
        r,
        Method::POST,
        "/swiftly/v1/setup",
        &th,
        body(),
        Some(local),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn real_socket_serves_health_and_a_problem_server_says_why() {
    let s = site_no_media();
    let app = boot(&s.cfg, default_scanner());
    let listener = engine_server::serve::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let router = app.router.clone();
    let server = tokio::spawn(engine_server::serve::serve(
        listener,
        router,
        engine_server::serve::Limits::default(),
        async {
            let _ = rx.await;
        },
    ));
    let text = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.write_all(b"GET /health HTTP/1.0\r\n\r\n").unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        out
    })
    .await
    .unwrap();
    assert!(text.starts_with("HTTP/1.0 200"), "{text}");
    assert!(text.contains("Healthy"));
    let _ = tx.send(());
    server.await.unwrap();
    app.close();

    // an unwritable /config: one clear message, 503, no crash
    let mut bad = s.cfg.clone();
    bad.config_dir = "/proc/nope".into();
    let app = boot(&bad, default_scanner());
    let (st, _, b) = call(&app.router, Method::GET, "/health", &[], None, None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert!(String::from_utf8_lossy(&b).contains("config_not_writable"));

    // the browser gets a sentence with the way out, not an id
    let (st, _, b) = call(&app.router, Method::GET, "/web/", &[], None, None).await;
    let page = String::from_utf8_lossy(&b).into_owned();
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        page.contains("PUID/PGID") && page.contains("docker compose logs"),
        "{page}"
    );
    assert!(!page.contains("/proc/nope"), "{page}");
}

fn site_no_media() -> Site {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        ..Config::default()
    };
    Site { _tmp: tmp, cfg }
}

fn jpeg(path: &Path, size: &str) {
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=size={size}:rate=1"))
        .args(["-frames:v", "1"])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg failed");
}

/// Metadata without a TMDB key: NFO text, a local folder image that replaces the frame grab,
/// resized images, and the status lines. No network is used.
#[tokio::test(flavor = "multi_thread")]
async fn nfo_and_local_images_fill_metadata_and_resize() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let s = site(true);
    let media = s.cfg.media_dir.clone();
    let show = media.join("TV/Nfo Show");
    clip(&show.join("Season 01/Nfo Show S01E01.mkv"));
    std::fs::write(
        show.join("tvshow.nfo"),
        "<tvshow><title>Nfo Show</title><plot>A plot from the NFO.</plot><genre>Drama</genre></tvshow>",
    )
    .unwrap();
    jpeg(&show.join("folder.jpg"), "600x900");
    let movie = media.join("Movies/Poster Movie (2021)");
    clip(&movie.join("Poster Movie (2021).mkv"));
    jpeg(&movie.join("poster.jpg"), "400x600");

    let app = boot_with_key(&s.cfg, default_scanner(), None);
    wait_scan(&app).await;
    let r = &app.router;
    let (_, _, b) = call(
        r,
        Method::POST,
        "/Users/AuthenticateByName",
        &[(
            "authorization",
            r#"MediaBrowser Client="Test", Device="Mac", DeviceId="jf2", Version="1""#,
        )],
        Some(json!({"Username": "alice", "Pw": "correct horse"})),
        None,
    )
    .await;
    let jt = js(&b)["AccessToken"].as_str().unwrap().to_owned();
    let jh = [("x-emby-token", jt.as_str())];
    let find = |name: &'static str, kind: &'static str| {
        let uri = format!("/Items?Recursive=true&IncludeItemTypes={kind}&SearchTerm={name}");
        async move {
            let (_, _, b) = call(r, Method::GET, &uri, &jh, None, None).await;
            js(&b)["Items"][0]["Id"].as_str().map(str::to_owned)
        }
    };
    let (mut series, mut movie_id) = (None, None);
    let t = Instant::now();
    while series.is_none() || movie_id.is_none() {
        assert!(t.elapsed() < Duration::from_secs(30), "items not found");
        series = find("Nfo", "Series").await;
        movie_id = find("Poster", "Movie").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (series, movie_id) = (series.unwrap(), movie_id.unwrap());

    // The metadata job runs by itself after the scan.
    let t = Instant::now();
    let item = loop {
        let (_, _, b) = call(r, Method::GET, &format!("/Items/{series}"), &jh, None, None).await;
        let v = js(&b);
        if v["Overview"].is_string() && v["ImageTags"]["Primary"].is_string() {
            break v;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "no metadata: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(item["Overview"], "A plot from the NFO.");
    assert_eq!(item["Genres"], json!(["Drama"]));

    // Resized to at most 200 wide.
    let (st, hd, body) = call(
        r,
        Method::GET,
        &format!("/Items/{series}/Images/Primary?maxWidth=200"),
        &jh,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ct = hd["content-type"].to_str().unwrap().to_owned();
    assert!(ct == "image/jpeg" || ct == "image/webp", "{ct}");
    let f = s.cfg.cache_dir.join("probe-resized");
    std::fs::write(&f, &body).unwrap();
    let d = engine_images::describe(&f).unwrap();
    assert!(d.width <= 200 && d.width > 0, "width {}", d.width);

    // A local poster replaces the frame grab of the movie (new tag, portrait picture).
    let t = Instant::now();
    let mut tag;
    loop {
        let (_, _, b) = call(
            r,
            Method::GET,
            &format!("/Items/{movie_id}"),
            &jh,
            None,
            None,
        )
        .await;
        tag = js(&b)["ImageTags"]["Primary"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        if !tag.is_empty() && !tag.contains('-') {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "poster not used: {tag}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (st, _, body) = call(
        r,
        Method::GET,
        &format!("/Items/{movie_id}/Images/Primary"),
        &jh,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    std::fs::write(&f, &body).unwrap();
    let d = engine_images::describe(&f).unwrap();
    assert!(d.height > d.width, "poster is portrait, not a frame grab");

    // Frame grabs live in /cache/thumbs: only served when that image dir is registered.
    let t = Instant::now();
    let ep = loop {
        let (_, _, b) = call(
            r,
            Method::GET,
            "/Items?Recursive=true&IncludeItemTypes=Episode",
            &jh,
            None,
            None,
        )
        .await;
        let found = js(&b)["Items"].as_array().and_then(|a| {
            a.iter()
                .find(|i| i["ImageTags"]["Primary"].is_string())
                .cloned()
        });
        if let Some(e) = found {
            break e["Id"].as_str().unwrap().to_owned();
        }
        assert!(t.elapsed() < Duration::from_secs(30), "no frame grab");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let (st, _, body) = call(
        r,
        Method::GET,
        &format!("/Items/{ep}/Images/Primary?maxWidth=100"),
        &jh,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "frame grab not served");
    assert!(!body.is_empty());

    // Status: anonymous sees only the id; the admin sees the line.
    let (_, _, b) = call(r, Method::GET, "/swiftly/v1/system", &[], None, None).await;
    let sys = js(&b);
    assert_eq!(sys["status"], "ok");
    assert!(
        sys["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "metadata_no_key" && p["severity"] == "info")
    );
    let (_, _, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "correct horse", "deviceId": "d9"})),
        None,
    )
    .await;
    let bearer = format!("Bearer {}", js(&b)["token"].as_str().unwrap());
    let (st, _, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/system/health",
        &[("authorization", bearer.as_str())],
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let line = js(&b)["metadata"].as_str().unwrap().to_owned();
    assert!(line.starts_with("tmdb: off, pending: "), "{line}");
}

/// A library typed "shows" in an old database that holds a few movie folders among many show
/// folders heals itself on the next start: it becomes mixed, the folders are scanned again and
/// the movies appear, without any user action.
#[tokio::test(flavor = "multi_thread")]
async fn old_shows_library_with_movie_folders_becomes_mixed_and_shows_the_movies() {
    let s = site_no_media();
    let test = s.cfg.media_dir.join("Test");
    let put = |rel: &str| {
        let p = test.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"not a real video").unwrap();
    };
    for i in 0..10 {
        put(&format!("Serien/Show {i}/Season 1/Show {i} - S01E01.mkv"));
    }
    let cfg = Config {
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..s.cfg.clone()
    };
    {
        // The old state: typed shows, folders scanned.
        let app = boot_with_key(&cfg, default_scanner(), None);
        wait_scan(&app).await;
    }
    put("Kino/Exit 8 (2025)/Exit 8 (2025).mkv");
    put("Kino/Toy Story 5 (2026)/Toy Story 5 (2026).mkv");
    let app = boot_with_key(&cfg, default_scanner(), None);
    wait_scan(&app).await;
    let r = &app.router;
    let (_, _, b) = call(
        r,
        Method::POST,
        "/Users/AuthenticateByName",
        &[(
            "authorization",
            r#"MediaBrowser Client="Test", Device="Mac", DeviceId="jf3", Version="1""#,
        )],
        Some(json!({"Username": "alice", "Pw": "correct horse"})),
        None,
    )
    .await;
    let jt = js(&b)["AccessToken"].as_str().unwrap().to_owned();
    let jh = [("x-emby-token", jt.as_str())];
    let t = Instant::now();
    loop {
        let (_, _, b) = call(
            r,
            Method::GET,
            "/Items?Recursive=true&IncludeItemTypes=Movie",
            &jh,
            None,
            None,
        )
        .await;
        let v = js(&b);
        if v["TotalRecordCount"] == 2 && v["Items"].as_array().is_some_and(|a| a.len() == 2) {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "movies not found: {v}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Until the NFO file of a title was read once, people with limits do not see the title, wherever
/// they look. Everybody else sees it at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_title_whose_nfo_could_not_be_read_waits_for_people_with_limits() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let s = site(true);
    let movies = s.cfg.media_dir.join("Movies");
    let nfo = movies.join("Broken Film (2021)/movie.nfo");
    clip(&movies.join("Broken Film (2021)/Broken Film (2021).mkv"));
    clip(&movies.join("Plain Film (2022)/Plain Film (2022).mkv"));
    // Cut off while it was written: nobody knows what comes after it.
    std::fs::write(&nfo, "<movie><title>Broken Film</title><tag>Hor").unwrap();

    let app = boot_with_key(&s.cfg, default_scanner(), None);
    wait_scan(&app).await;
    let r = &app.router;
    let sign_in = |name: &'static str, pw: &'static str| async move {
        let who =
            format!(r#"MediaBrowser Client="Test", Device="Mac", DeviceId="{name}", Version="1""#);
        let body = json!({"Username": name, "Pw": pw});
        let head = [("authorization", who.as_str())];
        let path = "/Users/AuthenticateByName";
        let (_, _, b) = call(r, Method::POST, path, &head, Some(body), None).await;
        let v = js(&b);
        (
            v["AccessToken"].as_str().unwrap_or_default().to_owned(),
            v["User"]["Id"].as_str().unwrap_or_default().to_owned(),
        )
    };
    let (root, _) = sign_in("alice", "correct horse").await;
    let root_head = [("x-emby-token", root.as_str())];
    let get = |token: String, uri: String| async move {
        let bearer = format!("Bearer {token}");
        let head = match uri.starts_with("/swiftly") {
            true => [("authorization", bearer.as_str())],
            false => [("x-emby-token", token.as_str())],
        };
        let (st, _, b) = call(r, Method::GET, &uri, &head, None, None).await;
        (st, String::from_utf8_lossy(&b).into_owned())
    };
    let found = || async {
        let uri = "/Items?Recursive=true&IncludeItemTypes=Movie".to_owned();
        js(get(root.clone(), uri).await.1.as_bytes())
    };
    let t = Instant::now();
    let all = loop {
        let v = found().await;
        if v["TotalRecordCount"] == 3 {
            break v;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "not scanned: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let id_of = |name: &str| {
        let l = all["Items"].as_array().unwrap();
        let x = l.iter().find(|x| x["Name"] == name).unwrap();
        x["Id"].as_str().unwrap().to_owned()
    };
    let broken = id_of("Broken Film");

    let mut kids = Vec::new();
    for (name, limits) in [
        ("blocked", json!({"blockedTags": ["Horror"]})),
        (
            "aged",
            json!({"parentalRating": "12", "blockUnratedItems": []}),
        ),
        ("free", json!({})),
    ] {
        let body = json!({"Name": name, "Password": "correct pony"});
        let (st, _, b) = call(r, Method::POST, "/Users/New", &root_head, Some(body), None).await;
        assert_eq!(st, StatusCode::OK);
        let uri = format!("/swiftly/v1/admin/users/{}", js(&b)["Id"].as_str().unwrap());
        let bearer = format!("Bearer {root}");
        let head = [("authorization", bearer.as_str())];
        let (st, _, b) = call(r, Method::PATCH, &uri, &head, Some(limits), None).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        let (token, user) = sign_in(name, "correct pony").await;
        assert!(!token.is_empty(), "{name}");
        kids.push((name, token, user));
    }
    // The metadata pass is through: nothing else is going to change by itself.
    tokio::time::sleep(Duration::from_secs(3)).await;
    for (name, token, user) in &kids {
        let sees = *name == "free";
        for uri in [
            "/Items?Recursive=true&IncludeItemTypes=Movie".to_owned(),
            "/Items?Recursive=true&SearchTerm=Broken".to_owned(),
            format!("/Users/{user}/Items/Latest?IncludeItemTypes=Movie"),
            format!("/Items?Ids={broken}"),
            "/swiftly/v1/items?kind=movie".to_owned(),
            "/swiftly/v1/search?q=broken".to_owned(),
        ] {
            let (st, b) = get(token.clone(), uri.clone()).await;
            assert_eq!(st, StatusCode::OK, "{name} {uri}: {b}");
            assert_eq!(b.contains("Broken Film"), sees, "{name} {uri}: {b}");
        }
        for uri in [
            format!("/Items/{broken}"),
            format!("/swiftly/v1/items/{broken}"),
            format!("/Videos/{broken}/stream?static=true"),
        ] {
            let (st, _) = get(token.clone(), uri.clone()).await;
            assert_eq!(st == StatusCode::NOT_FOUND, !sees, "{name} {uri}: {st}");
        }
    }

    // The administrator sees which one it is, and why.
    let (_, b) = get(root.clone(), "/swiftly/v1/admin/tasks".to_owned()).await;
    assert!(b.contains("Die NFO-Datei ist unvollständig."), "{b}");
    assert!(b.contains("Broken Film"), "{b}");

    // Whole again and harmless: the next look at the library opens it.
    let whole = "<movie><title>Broken Film</title><mpaa>6</mpaa><tag>Comedy</tag></movie>";
    std::fs::write(&nfo, whole).unwrap();
    let (st, _, _) = call(r, Method::POST, "/Library/Refresh", &root_head, None, None).await;
    assert!(st.is_success());
    for (name, token, _) in &kids {
        let t = Instant::now();
        loop {
            let (st, _) = get(token.clone(), format!("/Items/{broken}")).await;
            if st == StatusCode::OK {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "{name}: {st}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}
