//! SETUP-1 against the real server: the folder rules (AC-W4, AC-W5), the import probe, Seerr over
//! HTTP (AC-S2), the sealed keys and `SWIFTLY_ALLOW_SETUP=false`. Test accounts only.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_server::{App, Config, boot, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const BASE: &str = "/swiftly/v1";

struct Site {
    tmp: tempfile::TempDir,
    cfg: Config,
}

fn touch(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"x").unwrap();
}

fn site() -> Site {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    touch(&r.join("media/Filme/Film A (2020)/Film A (2020).mkv"));
    touch(&r.join("media/Filme/Film B (2021)/Film B (2021).mkv"));
    touch(&r.join("media/Serien/Show/Season 01/Show S01E01.mkv"));
    touch(&r.join("media/Musik/Album/01 Song.flac"));
    for junk in ["lost+found", "@eaDir", "#recycle", ".hidden"] {
        std::fs::create_dir_all(r.join("media").join(junk)).unwrap();
    }
    // a folder the server can not read, and a place outside the media folder
    std::fs::create_dir_all(r.join("media/Privat")).unwrap();
    touch(&r.join("outside/secret.mkv"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/", r.join("media/RootLink")).unwrap();
        std::os::unix::fs::symlink(r.join("outside"), r.join("media/Escape")).unwrap();
    }
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        ..Config::default()
    };
    Site { tmp, cfg }
}

fn unreadable_works(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::read_dir(p).is_err()
}

struct R {
    status: StatusCode,
    json: Value,
}

async fn call(app: &Router, m: Method, uri: &str, auth: Option<&str>, body: Option<Value>) -> R {
    let mut b = Request::builder().method(m).uri(format!("{BASE}{uri}"));
    if let Some(t) = auth {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    R {
        status,
        json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// `POST /setup` with the token from the config folder; returns the bearer.
async fn first_admin(app: &Router, cfg: &Config) -> String {
    let token = std::fs::read_to_string(engine_server::setup_token::path(&cfg.config_dir)).unwrap();
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("{BASE}/setup"))
        .header("content-type", "application/json")
        .header("x-swiftly-setup-token", token.trim())
        .body(Body::from(
            json!({"username": "setup-test", "password": "long enough pw"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let b = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&b).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn boot_app(cfg: &Config) -> App {
    boot(cfg, default_scanner())
}

fn db_file(cfg: &Config) -> PathBuf {
    std::fs::read_dir(&cfg.config_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "db"))
        .expect("database file")
}

fn setting(cfg: &Config, key: &str) -> Option<String> {
    let c = rusqlite::Connection::open(db_file(cfg)).unwrap();
    c.query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| {
        r.get(0)
    })
    .ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn ac_w4_detect_lists_readable_folders_and_flags_the_rest() {
    let s = site();
    #[cfg(unix)]
    let can_hide = unreadable_works(&s.tmp.path().join("media/Privat"));
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let f = r.json["folders"].as_array().unwrap();
    let by = |n: &str| f.iter().find(|x| x["name"] == n);
    let (film, serien, musik) = (
        by("Filme").unwrap(),
        by("Serien").unwrap(),
        by("Musik").unwrap(),
    );
    assert_eq!(
        (
            film["kind"].as_str(),
            film["videoCount"].as_u64(),
            film["readable"].as_bool()
        ),
        (Some("movies"), Some(2), Some(true))
    );
    assert_eq!(
        (serien["kind"].as_str(), serien["videoCount"].as_u64()),
        (Some("shows"), Some(1))
    );
    assert_eq!(musik["kind"], "music");
    // NAS junk, hidden folders and links are not offered
    for junk in [
        "lost+found",
        "@eaDir",
        "#recycle",
        ".hidden",
        "RootLink",
        "Escape",
    ] {
        assert!(by(junk).is_none(), "{junk} was listed");
    }
    #[cfg(unix)]
    if can_hide {
        assert_eq!(by("Privat").unwrap()["readable"], false);
        std::fs::set_permissions(
            s.tmp.path().join("media/Privat"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ac_w5_system_folders_and_links_are_refused_as_libraries_and_in_the_browser() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let media = s.tmp.path().join("media");
    let outside = s.tmp.path().join("outside");
    let traversal = format!("{}/Filme/../../outside", media.display());
    let bad = [
        "/".to_owned(),
        "/etc".to_owned(),
        "/proc".to_owned(),
        s.cfg.config_dir.display().to_string(),
        outside.display().to_string(),
        media.join("RootLink").display().to_string(),
        media.join("Escape").display().to_string(),
        // a path THROUGH a link that points out
        media.join("Escape/..").display().to_string(),
        media.join("RootLink/etc").display().to_string(),
        traversal,
    ];
    let before = call(&app.router, Method::GET, "/libraries", Some(&t), None)
        .await
        .json["libraries"]
        .as_array()
        .unwrap()
        .len();
    for p in &bad {
        let r = call(
            &app.router,
            Method::PUT,
            "/setup/libraries",
            Some(&t),
            Some(json!({"libraries": [{"path": p, "name": "X", "kind": "movies"}]})),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "library {p}");
        let r = call(
            &app.router,
            Method::GET,
            &format!(
                "/setup/browse?path={}",
                p.replace('/', "%2F").replace('+', "%2B")
            ),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "browse {p}");
        assert!(r.json["message"].as_str().unwrap().len() > 5);
    }
    // a good folder next to a bad one: nothing is created (/usr: not a link on Linux or macOS, unlike /etc)
    std::fs::create_dir_all(media.join("Neu")).unwrap();
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(json!({"libraries": [
            {"path": media.join("Neu").display().to_string(), "name": "Neu", "kind": "movies"},
            {"path": "/usr", "name": "Usr", "kind": "movies"}
        ]})),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let after = call(&app.router, Method::GET, "/libraries", Some(&t), None)
        .await
        .json["libraries"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(before, after);
    assert!(
        r.json["message"]
            .as_str()
            .unwrap()
            .contains("system folder")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_and_save_libraries_stay_inside_the_media_roots() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let media = std::fs::canonicalize(s.tmp.path().join("media")).unwrap();

    // no path: the roots
    let r = call(&app.router, Method::GET, "/setup/browse", Some(&t), None).await;
    let roots: Vec<_> = r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap().to_owned())
        .collect();
    assert!(roots.contains(&media.display().to_string()), "{roots:?}");
    // the media folder: folders only, no files, no junk, no links; no way up out of the root
    let r = call(
        &app.router,
        Method::GET,
        &format!(
            "/setup/browse?path={}",
            media.display().to_string().replace('/', "%2F")
        ),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let names: Vec<_> = r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Filme", "Musik", "Privat", "Serien"]);
    assert!(r.json["parent"].is_null());
    // one level down: parent is the root
    let filme = media.join("Filme");
    let r = call(
        &app.router,
        Method::GET,
        &format!(
            "/setup/browse?path={}",
            filme.display().to_string().replace('/', "%2F")
        ),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(r.json["parent"], media.display().to_string());
    assert_eq!(r.json["entries"].as_array().unwrap().len(), 2);

    // add: new folder created, same folder again skipped (saving twice is safe)
    std::fs::create_dir_all(media.join("Neu")).unwrap();
    let body = json!({"libraries": [{"path": media.join("Neu").display().to_string(), "name": "Neu", "kind": "shows"}]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body.clone()),
    )
    .await;
    assert_eq!(
        (r.status, r.json["created"].clone()),
        (StatusCode::OK, json!(1))
    );
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body),
    )
    .await;
    assert_eq!(r.json["created"], 0);
    let libs = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    let neu = libs.json["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "Neu")
        .unwrap()
        .clone();
    assert_eq!(neu["kind"], "shows");
}

#[tokio::test(flavor = "multi_thread")]
async fn import_detect_finds_a_jellyfin_copy_and_skips_old_or_broken_ones() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(
        &app.router,
        Method::GET,
        "/setup/detect/import",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(r.json["sources"], json!([]));
    let imp = s.cfg.config_dir.join("import");
    std::fs::create_dir_all(&imp).unwrap();
    std::fs::write(imp.join("jellyfin.db"), b"not a database").unwrap();
    let r = call(
        &app.router,
        Method::GET,
        "/setup/detect/import",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(r.json["sources"], json!([]), "a broken file is skipped");
    std::fs::remove_file(imp.join("jellyfin.db")).unwrap();
    let c = rusqlite::Connection::open(imp.join("jellyfin.db")).unwrap();
    // A real 10.11 schema (the import refuses a database without the known layout); the fixture
    // holds 2 users and 5 titles beside its folders, which are not counted. The dump lists tables
    // alphabetically, so rows may come before the table they point to.
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute_batch(include_str!(
        "../../../engine-import/tests/fixtures/jellyfin-10.11.sql"
    ))
    .unwrap();
    drop(c);
    let r = call(
        &app.router,
        Method::GET,
        "/setup/detect/import",
        Some(&t),
        None,
    )
    .await;
    let src = &r.json["sources"][0];
    assert_eq!(
        (
            src["kind"].as_str(),
            src["users"].as_u64(),
            src["items"].as_u64(),
            src["version"].as_str()
        ),
        (Some("jellyfin"), Some(2), Some(5), Some("10.11"))
    );
    assert!(
        src["path"]
            .as_str()
            .unwrap()
            .ends_with("import/jellyfin.db")
    );
    // a link in the import folder that points out is not followed
    std::fs::remove_file(imp.join("jellyfin.db")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            s.tmp.path().join("outside/secret.mkv"),
            imp.join("jellyfin.db"),
        )
        .unwrap();
        let r = call(
            &app.router,
            Method::GET,
            "/setup/detect/import",
            Some(&t),
            None,
        )
        .await;
        assert_eq!(r.json["sources"], json!([]));
    }
}

/// A tiny Seerr: `/api/v1/status` (open) and `/api/v1/settings/jellyfin` (key `good-key`).
async fn fake_seerr(server_id: Option<&'static str>) -> String {
    use axum::Json;
    use axum::http::HeaderMap;
    use axum::routing::get;
    let app = Router::new()
        .route(
            "/api/v1/status",
            get(|| async { Json(json!({"version": "3.2.0"})) }),
        )
        .route(
            "/api/v1/settings/jellyfin",
            get(move |h: HeaderMap| async move {
                if h.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("good-key") {
                    return (StatusCode::FORBIDDEN, Json(json!({"message": "no"})));
                }
                let mut v = json!({"ip": "jellyfin", "port": 8096});
                if let Some(id) = server_id {
                    v["serverId"] = json!(id);
                }
                (StatusCode::OK, Json(v))
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn ac_s2_seerr_test_save_and_the_key_is_never_stored_in_clear() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let engine_id = call(&app.router, Method::GET, "/system", None, None)
        .await
        .json["serverId"]
        .as_str()
        .unwrap()
        .to_owned();
    let old = fake_seerr(Some("0123456789abcdef0123456789abcdef")).await;
    let test = |url: &str, key: &str| json!({"url": url, "apiKey": key});

    let r = call(
        &app.router,
        Method::POST,
        "/setup/seerr/test",
        Some(&t),
        Some(test(&old, "wrong-key")),
    )
    .await;
    assert_eq!(
        (r.json["ok"].clone(), r.json["reason"].clone()),
        (json!(false), json!("key"))
    );
    let r = call(
        &app.router,
        Method::POST,
        "/setup/seerr/test",
        Some(&t),
        Some(test("http://127.0.0.1:9", "good-key")),
    )
    .await;
    assert_eq!(r.json["reason"], "unreachable");
    let r = call(
        &app.router,
        Method::POST,
        "/setup/seerr/test",
        Some(&t),
        Some(test("ftp://x", "good-key")),
    )
    .await;
    assert_eq!(r.json["reason"], "url");
    // an address that is not Seerr (our own engine answers 404 on /api/v1/status without a key)
    let r = call(
        &app.router,
        Method::POST,
        "/setup/seerr/test",
        Some(&t),
        Some(test("http://169.254.169.254", "good-key")),
    )
    .await;
    assert_eq!(r.json["reason"], "url", "link-local addresses are refused");
    // right key, Seerr still on another media server: the hint
    let r = call(
        &app.router,
        Method::POST,
        "/setup/seerr/test",
        Some(&t),
        Some(test(&old, "good-key")),
    )
    .await;
    assert_eq!(
        (
            r.json["ok"].clone(),
            r.json["version"].clone(),
            r.json["pointsAtOldJellyfin"].clone()
        ),
        (json!(true), json!("3.2.0"), json!(true))
    );
    assert_eq!(r.json["hint"], "old_jellyfin");
    assert!(!r.json.to_string().contains("good-key"));
    // Seerr already uses this engine's id: no hint
    let mine: &'static str = Box::leak(engine_id.into_boxed_str());
    let here = fake_seerr(Some(mine)).await;
    let r = call(
        &app.router,
        Method::POST,
        "/setup/seerr/test",
        Some(&t),
        Some(test(&here, "good-key")),
    )
    .await;
    assert_eq!(r.json["pointsAtOldJellyfin"], false);

    // save: the address is stored, the key only sealed
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/seerr",
        Some(&t),
        Some(test(&here, "good-key")),
    )
    .await;
    assert_eq!(
        (r.status, r.json["saved"].clone()),
        (StatusCode::OK, json!(true))
    );
    assert!(!r.json.to_string().contains("good-key"));
    assert_eq!(
        setting(&s.cfg, "seerr.url").unwrap(),
        json!(here).to_string()
    );
    let sealed = setting(&s.cfg, "seerr.key_sealed").unwrap();
    assert!(!sealed.contains("good-key") && sealed.len() > 60);
    for file in std::fs::read_dir(&s.cfg.config_dir).unwrap().flatten() {
        if file.path().is_file() {
            let bytes = std::fs::read(file.path()).unwrap();
            assert!(
                !bytes.windows(8).any(|w| w == b"good-key"),
                "{} holds the key",
                file.path().display()
            );
        }
    }
    // an unusable address is refused
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/seerr",
        Some(&t),
        Some(test("http://user:pw@host", "k")),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn metadata_is_stored_and_the_tmdb_key_is_sealed() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/metadata",
        Some(&t),
        Some(json!({"language": "de-DE", "country": "DE", "tmdbKey": "tmdb-secret-123"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(setting(&s.cfg, "metadata.language").unwrap(), "\"de-DE\"");
    let sealed = setting(&s.cfg, "metadata.tmdb_key_sealed").unwrap();
    assert!(!sealed.contains("tmdb-secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ac_w3_every_step_skipped_still_completes_and_the_libraries_are_there() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(&app.router, Method::POST, "/setup/complete", Some(&t), None).await;
    assert_eq!(
        (r.status, r.json["done"].clone()),
        (StatusCode::OK, json!(true))
    );
    // the media folders found at start are libraries; nothing here needed the network
    let libs = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    let names: Vec<_> = libs.json["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap().to_owned())
        .collect();
    for n in ["Filme", "Serien", "Musik"] {
        assert!(names.contains(&n.to_owned()), "{names:?}");
    }
    assert_eq!(
        call(&app.router, Method::GET, "/system", None, None)
            .await
            .json["setupPending"],
        false
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_setup_false_has_no_token_no_wizard_and_404_everywhere() {
    let s = site();
    let cfg = Config {
        allow_setup: false,
        ..s.cfg.clone()
    };
    let app = boot_app(&cfg);
    assert!(
        !engine_server::setup_token::path(&cfg.config_dir).exists(),
        "no token is written"
    );
    let r = call(
        &app.router,
        Method::POST,
        "/setup",
        None,
        Some(json!({"username": "a", "password": "long enough pw"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // an admin from the environment signs in; every setup route is 404 for it
    drop(app);
    let cfg = Config {
        admin_user: Some("env-admin".into()),
        admin_password: Some("long enough pw".into()),
        ..cfg
    };
    let app = boot_app(&cfg);
    let r = call(
        &app.router,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": "env-admin", "password": "long enough pw", "deviceId": "d"})),
    )
    .await;
    let t = r.json["token"].as_str().unwrap().to_owned();
    for (m, uri) in [
        (Method::GET, "/setup/detect"),
        (Method::GET, "/setup/browse"),
        (Method::GET, "/setup/detect/import"),
        (Method::POST, "/setup/complete"),
    ] {
        let r = call(&app.router, m, uri, Some(&t), None).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn a_music_folder_counts_its_songs_so_the_wizard_ticks_it() {
    let s = site();
    let media = s.tmp.path().join("media");
    touch(&media.join("Music/Artist/Album/01 Song.flac"));
    touch(&media.join("Music/Artist/Album/02 Song.mp3"));
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    let f = r.json["folders"].as_array().unwrap();
    let music = f.iter().find(|x| x["name"] == "Music").unwrap();
    assert_eq!(music["kind"], "music");
    assert_eq!(
        music["videoCount"], 2,
        "songs count, or the wizard leaves music unticked"
    );
}

#[tokio::test]
async fn books_folders_are_recognised_but_shown_to_nobody() {
    let s = site();
    let media = s.tmp.path().join("media");
    touch(&media.join("Hörbücher/Autor/Roman/Roman.m4b"));
    touch(&media.join("Lesestoff/Autor/Buch.epub"));
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    let f = r.json["folders"].as_array().unwrap();
    let by = |n: &str| f.iter().find(|x| x["name"] == n).unwrap();
    // by name (not music, although "Hörbücher" holds audio) and by content
    assert_eq!(by("Hörbücher")["kind"], "books");
    assert_eq!(by("Lesestoff")["kind"], "books");
    assert_eq!(by("Lesestoff")["videoCount"], 1, "the wizard ticks by this");

    // neither became a library by itself
    let libs = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    let shown = |v: &Value, n: &str| {
        let l = v["libraries"].as_array().unwrap();
        l.iter().find(|l| l["name"] == n).map(|l| l["kind"].clone())
    };
    assert_eq!(shown(&libs.json, "Filme"), Some(json!("movies")));
    assert_eq!(shown(&libs.json, "Hörbücher"), None);
    assert_eq!(shown(&libs.json, "Lesestoff"), None);

    // saved as books on request: kept, listed for the administrator, shown to nobody
    touch(&media.join("Neu/Autor/Buch.epub"));
    let path = std::fs::canonicalize(media.join("Neu")).unwrap();
    let body = json!({"libraries": [{"path": path.display().to_string(), "name": "Neu", "kind": "books"}]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body),
    )
    .await;
    assert_eq!(
        (r.status, r.json["created"].clone()),
        (StatusCode::OK, json!(1))
    );
    let libs = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    assert_eq!(shown(&libs.json, "Neu"), None);
    let libs = call(&app.router, Method::GET, "/admin/libraries", Some(&t), None).await;
    assert_eq!(shown(&libs.json, "Neu"), Some(json!("books")));
    assert_eq!(shown(&libs.json, "Hörbücher"), None);
    let bad =
        json!({"libraries": [{"path": path.display().to_string(), "name": "X", "kind": "comics"}]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(bad),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

fn library_roots(app: &Router, t: &str) -> impl std::future::Future<Output = Vec<String>> {
    let app = app.clone();
    let t = t.to_owned();
    async move {
        let r = call(&app, Method::GET, "/libraries", Some(&t), None).await;
        let mut names: Vec<String> = r.json["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn save_libraries_skips_folders_that_already_are_libraries() {
    let s = site();
    let media = s.tmp.path().join("media");
    let app = boot_app(&s.cfg);
    // Made after boot: not a library yet (an empty new folder waits for its first media file).
    std::fs::create_dir_all(media.join("Dokus")).unwrap();
    let t = first_admin(&app.router, &s.cfg).await;
    let before = library_roots(&app.router, &t).await;
    assert!(before.contains(&"Filme".to_owned()), "{before:?}");
    // Boot already made "Filme": saving it again changes nothing, the new folder is created.
    let body = json!({"libraries": [
        {"path": media.join("Filme").display().to_string(), "name": "Filme neu", "kind": "movies"},
        {"path": media.join("Dokus").display().to_string(), "name": "Dokus", "kind": "movies"},
    ]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body.clone()),
    )
    .await;
    assert_eq!(
        (r.status, r.json["created"].clone()),
        (StatusCode::OK, json!(1)),
        "{}",
        r.json
    );
    // The same request again is idempotent.
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body),
    )
    .await;
    assert_eq!(
        (r.status, r.json["created"].clone()),
        (StatusCode::OK, json!(0))
    );
    let after = library_roots(&app.router, &t).await;
    assert_eq!(after.iter().filter(|n| *n == "Filme").count(), 1);
    assert!(!after.contains(&"Filme neu".to_owned()), "{after:?}");
    assert_eq!(after.iter().filter(|n| *n == "Dokus").count(), 1);
}

/// Boot makes a library of every folder before anybody is asked. What is unticked then goes again, and so does what is
/// removed later: neither comes back at the next look or start, no file is touched, and adding the folder brings it back.
#[tokio::test(flavor = "multi_thread")]
async fn an_unticked_folder_and_a_removed_library_stay_away() {
    let s = site();
    let media = s.tmp.path().join("media");
    let film = media.join("sort/Heat (1995)/Heat (1995).mkv");
    touch(&film);
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let had = library_roots(&app.router, &t).await;
    assert!(had.contains(&"sort".to_owned()), "{had:?}");
    let at = |n: &str| media.join(n).display().to_string();
    let save = |body: Value| {
        let (router, t) = (app.router.clone(), t.clone());
        async move {
            call(
                &router,
                Method::PUT,
                "/setup/libraries",
                Some(&t),
                Some(body),
            )
            .await
        }
    };
    // A folder that is no path of ours changes nothing.
    let bad = json!({"libraries": [], "leave": ["/etc"]});
    assert_eq!(save(bad).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(library_roots(&app.router, &t).await, had);

    let films = json!({"path": at("Filme"), "name": "Filme", "kind": "movies"});
    let r = save(json!({"libraries": [films], "leave": [at("sort"), at("Filme")]})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut want: Vec<String> = had.iter().filter(|n| *n != "sort").cloned().collect();
    assert_eq!(library_roots(&app.router, &t).await, want, "ticked wins");
    assert_eq!(app.check_new_libraries(), 0);

    // Later, in the settings: "Serien" goes.
    let all = call(&app.router, Method::GET, "/admin/libraries", Some(&t), None).await;
    let id = all.json["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "Serien")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let uri = format!("/admin/libraries/{id}");
    let r = call(&app.router, Method::DELETE, &uri, None, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = call(&app.router, Method::DELETE, &uri, Some(&t), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = call(&app.router, Method::DELETE, &uri, Some(&t), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    want.retain(|n| n != "Serien");
    assert_eq!(library_roots(&app.router, &t).await, want);
    assert_eq!(app.check_new_libraries(), 0);
    drop(app);

    let app = boot_app(&s.cfg);
    assert_eq!(library_roots(&app.router, &t).await, want, "after a start");
    assert_eq!(app.check_new_libraries(), 0);
    assert!(film.is_file() && media.join("Serien").is_dir());

    let sort = json!({"libraries": [{"path": at("sort"), "name": "sort", "kind": "movies"}]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(sort),
    )
    .await;
    assert_eq!(r.json["created"], 1, "{}", r.json);
    drop(app);
    let app = boot_app(&s.cfg);
    assert!(
        library_roots(&app.router, &t)
            .await
            .contains(&"sort".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_after_setup_keeps_the_admin_and_adds_no_second_library() {
    let s = site();
    let media = s.tmp.path().join("media");
    let app = boot_app(&s.cfg);
    // Made after boot: not a library yet (an empty new folder waits for its first media file).
    std::fs::create_dir_all(media.join("Dokus")).unwrap();
    let t = first_admin(&app.router, &s.cfg).await;
    let token_file = engine_server::setup_token::path(&s.cfg.config_dir);
    assert!(
        !token_file.exists(),
        "the token file is removed by the setup"
    );
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(json!({"libraries": [
            {"path": media.join("Dokus").display().to_string(), "name": "Dokus", "kind": "movies"},
        ]})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(&app.router, Method::POST, "/setup/complete", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let before = library_roots(&app.router, &t).await;
    drop(app);

    // Second start on the same config folder.
    let app = boot_app(&s.cfg);
    assert!(app.setup_token.is_none(), "an admin exists: no new token");
    assert!(!token_file.exists(), "no new token file either");
    let r = call(&app.router, Method::GET, "/system", None, None).await;
    assert_eq!(
        (
            r.json["setupRequired"].clone(),
            r.json["setupPending"].clone()
        ),
        (json!(false), json!(false))
    );
    // The wizard is closed, whatever token is sent.
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("{BASE}/setup"))
        .header("content-type", "application/json")
        .header("x-swiftly-setup-token", "anything")
        .body(Body::from(
            json!({"username": "intruder", "password": "long enough pw"}).to_string(),
        ))
        .unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // The admin signs in with the password from the setup ...
    let r = call(
        &app.router,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": "setup-test", "password": "long enough pw", "deviceId": "d2"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t2 = r.json["token"].as_str().unwrap().to_owned();
    // ... and boot's apply_libraries made no second copy of the detected or the saved folders.
    let after = library_roots(&app.router, &t2).await;
    assert_eq!(after, before);
    for n in ["Filme", "Serien", "Musik", "Dokus"] {
        assert_eq!(after.iter().filter(|x| *x == n).count(), 1, "{after:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_media_folder_gives_an_empty_detect_and_no_panic() {
    let s = site();
    let cfg = Config {
        media_dir: s.tmp.path().join("nicht-da"),
        ..s.cfg.clone()
    };
    let app = boot_app(&cfg);
    let t = first_admin(&app.router, &cfg).await;
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    assert_eq!(
        (r.status, r.json["folders"].clone()),
        (StatusCode::OK, json!([]))
    );
    // The root list (the machine's /media*, /mnt/* may be in it) never names the missing folder.
    let r = call(&app.router, Method::GET, "/setup/browse", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let missing = cfg.media_dir.display().to_string();
    assert!(
        r.json["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["path"] != missing),
        "{}",
        r.json
    );
    // A folder below the missing media dir is refused, not created.
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(json!({"libraries": [
            {"path": cfg.media_dir.join("Filme").display().to_string(), "name": "Filme", "kind": "movies"},
        ]})),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json);
    // Nothing became a library, and the wizard still completes.
    assert_eq!(library_roots(&app.router, &t).await, Vec::<String>::new());
    let r = call(&app.router, Method::POST, "/setup/complete", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_media_folder_gives_an_empty_detect_and_no_panic() {
    let s = site();
    let media = s.tmp.path().join("media");
    if !unreadable_works(&media) {
        return; // running as root: nothing is unreadable
    }
    let restore = || {
        std::fs::set_permissions(&media, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    };
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    assert_eq!(
        (r.status, r.json["folders"].clone()),
        (StatusCode::OK, json!([]))
    );
    // The root list names the folder and says it can not be read; opening it is a clear 400.
    let r = call(&app.router, Method::GET, "/setup/browse", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let real = std::fs::canonicalize(&media).unwrap().display().to_string();
    let entry = r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == real)
        .unwrap_or_else(|| panic!("media root missing in {}", r.json))
        .clone();
    assert_eq!(entry["readable"], false);
    let r = call(
        &app.router,
        Method::GET,
        &format!("/setup/browse?path={}", media.display()),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json);
    assert_eq!(library_roots(&app.router, &t).await, Vec::<String>::new());
    restore();
}

async fn kind_of(app: &Router, t: &str, name: &str) -> String {
    let r = call(app, Method::GET, "/libraries", Some(t), None).await;
    r.json["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing in {}", r.json))["kind"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_type_chosen_in_the_wizard_wins_over_the_sniffer_now_and_after_a_restart() {
    let s = site();
    let media = s.tmp.path().join("media");
    // Loose video files: the sniffer calls this folder "movies"; the admin knows they are shows.
    touch(&media.join("Dokus/Doku A (2020).mkv"));
    touch(&media.join("Dokus/Doku B (2021).mkv"));
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    assert_eq!(kind_of(&app.router, &t, "Dokus").await, "movies");
    // The wizard offers the detected folder; the admin changes its type and saves.
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(json!({"libraries": [
            {"path": media.join("Dokus").display().to_string(), "name": "Dokus", "kind": "shows"},
        ]})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        kind_of(&app.router, &t, "Dokus").await,
        "shows",
        "the saved type is ignored for a folder boot already knew"
    );
    let r = call(&app.router, Method::POST, "/setup/complete", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    drop(app);

    // The next start sniffs the folder again: a person's choice is never overwritten.
    let app = boot_app(&s.cfg);
    let r = call(
        &app.router,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": "setup-test", "password": "long enough pw", "deviceId": "d3"})),
    )
    .await;
    let t = r.json["token"].as_str().unwrap().to_owned();
    assert_eq!(
        kind_of(&app.router, &t, "Dokus").await,
        "shows",
        "the boot sniffer retyped a library the admin chose"
    );
}

/// 40 folders of loose files (the sniffer says "movies"), all chosen as "shows" in one wizard
/// step: every choice is saved (the old comma list in a 1024-byte setting broke at about 32)
/// and survives the next start, where the sniffer looks at the folders again.
#[tokio::test(flavor = "multi_thread")]
async fn forty_chosen_types_are_saved_at_once_and_survive_a_restart() {
    let s = site();
    let media = s.tmp.path().join("media");
    let names: Vec<String> = (1..=40).map(|i| format!("Dokus {i:02}")).collect();
    for n in &names {
        touch(&media.join(n).join("Doku A (2020).mkv"));
        touch(&media.join(n).join("Doku B (2021).mkv"));
    }
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    assert_eq!(kind_of(&app.router, &t, "Dokus 40").await, "movies");
    let libs: Vec<Value> = names
        .iter()
        .map(|n| json!({"path": media.join(n).display().to_string(), "name": n, "kind": "shows"}))
        .collect();
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(json!({"libraries": libs})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for n in &names {
        assert_eq!(kind_of(&app.router, &t, n).await, "shows", "{n}");
    }
    assert_eq!(
        setting(&s.cfg, "library.kind_chosen"),
        None,
        "the choices belong on the library row, not in a setting"
    );
    let r = call(&app.router, Method::POST, "/setup/complete", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    drop(app);

    let app = boot_app(&s.cfg);
    let r = call(
        &app.router,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": "setup-test", "password": "long enough pw", "deviceId": "d4"})),
    )
    .await;
    let t = r.json["token"].as_str().unwrap().to_owned();
    for n in &names {
        assert_eq!(
            kind_of(&app.router, &t, n).await,
            "shows",
            "the boot sniffer retyped {n}"
        );
    }
}

/// A folder with films and series side by side: detected as mixed, and saving the wizard's own
/// answer keeps it mixed (it became "movies" for good, and the series were gone).
#[tokio::test]
async fn a_mixed_folder_stays_mixed() {
    let s = site();
    let media = s.tmp.path().join("media");
    touch(&media.join("Alles/Heat (1995)/Heat (1995).mkv"));
    touch(&media.join("Alles/Dark/Season 01/Dark S01E01.mkv"));
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    let folders = r.json["folders"].as_array().unwrap();
    let f = folders.iter().find(|x| x["name"] == "Alles").unwrap();
    assert_eq!(f["kind"], "mixed");
    let body = json!({"libraries": [{"path": f["path"], "name": "Alles", "kind": f["kind"]}]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(kind_of(&app.router, &t, "Alles").await, "mixed");
}

/// Puts the 10.11 fixture into the import folder; its movies library is called `Kino` and lies in
/// `kino`, its shows library names `shows`.
fn old_jellyfin(cfg: &Config, kino: &str, shows: &str) -> String {
    let imp = cfg.config_dir.join("import");
    std::fs::create_dir_all(&imp).unwrap();
    let file = imp.join("jellyfin.db");
    let _ = std::fs::remove_file(&file);
    let c = rusqlite::Connection::open(&file).unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute_batch(include_str!(
        "../../../engine-import/tests/fixtures/jellyfin-10.11.sql"
    ))
    .unwrap();
    for (name, new, root) in [("Movies", "Kino", kino), ("Shows", "Reihen", shows)] {
        let n = c
            .execute(
                "UPDATE BaseItems SET Name = ?2, Data = json_set(Data, '$.PhysicalLocationsList', json_array('/config/root/default/' || ?2, ?3)) \
                 WHERE Name = ?1 AND Type LIKE '%CollectionFolder'",
                [name, new, root],
            )
            .unwrap();
        assert_eq!(n, 1);
    }
    file.display().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_path_outside_the_media_roots_is_refused() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let media = s.tmp.path().join("media");
    let names = |v: &Value| -> Vec<String> {
        v["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let before = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    for bad in [
        "/".to_owned(),
        "/etc".to_owned(),
        s.cfg.config_dir.display().to_string(),
        s.tmp.path().join("outside").display().to_string(),
        media.join("Escape").display().to_string(),
        media.join("RootLink/etc").display().to_string(),
        format!("{}/Filme/../../outside", media.display()),
    ] {
        let db = old_jellyfin(&s.cfg, &bad, "/gone/too");
        let r = call(
            &app.router,
            Method::POST,
            "/admin/import/libraries",
            Some(&t),
            Some(json!({"source": "jellyfin", "dbFile": db, "dryRun": false})),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json);
        let kino = &r.json["libraries"][0];
        assert_eq!(
            (kino["action"].as_str(), kino["reason"].as_str()),
            (Some("skip"), Some("folder_missing")),
            "{bad}: {kino}"
        );
        assert!(kino["roots"][0]["to"].is_null());
    }
    let after = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    assert_eq!(names(&before.json), names(&after.json));
}

/// The whole way: preview, libraries, and people only once those libraries have been read.
#[tokio::test(flavor = "multi_thread")]
async fn libraries_come_first_and_people_wait_for_their_scan() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let media = std::fs::canonicalize(s.tmp.path().join("media")).unwrap();
    let db = old_jellyfin(
        &s.cfg,
        &media.join("Filme").display().to_string(),
        &media.join("Serien").display().to_string(),
    );
    let post = |path: &'static str, dry: bool| {
        let body = json!({"source": "jellyfin", "dbFile": db, "dryRun": dry});
        let (router, t) = (app.router.clone(), t.clone());
        async move { call(&router, Method::POST, path, Some(&t), Some(body)).await }
    };
    let r = post("/admin/import/libraries", true).await;
    assert_eq!(r.json["dryRun"], true);
    assert_eq!(r.json["libraries"][0]["action"], "adopt");
    let r = post("/admin/import/libraries", false).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json);
    let l = call(&app.router, Method::GET, "/libraries", Some(&t), None).await;
    let names: Vec<_> = l.json["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"Kino") && names.contains(&"Reihen"),
        "{names:?}"
    );
    // A preview is never held back; the real run is until the titles are there.
    assert_eq!(post("/admin/import", true).await.status, StatusCode::OK);
    let mut last = StatusCode::OK;
    for _ in 0..600 {
        last = post("/admin/import", false).await.status;
        if last != StatusCode::TOO_MANY_REQUESTS {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(last, StatusCode::OK);
}

/// A folder whose smaller part came over as a library of its own: the rest of it is on offer.
#[tokio::test(flavor = "multi_thread")]
async fn the_rest_of_a_folder_is_still_offered() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let media = std::fs::canonicalize(s.tmp.path().join("media")).unwrap();
    let db = old_jellyfin(
        &s.cfg,
        &media.join("Filme/Film A (2020)").display().to_string(),
        &media.join("Serien/Show").display().to_string(),
    );
    let r = call(
        &app.router,
        Method::POST,
        "/admin/import/libraries",
        Some(&t),
        Some(json!({"source": "jellyfin", "dbFile": db, "dryRun": false})),
    )
    .await;
    assert_eq!(r.json["libraries"][0]["action"], "create", "{:?}", r.json);
    assert_eq!(r.json["libraries"][0]["replaces"], json!(["Filme"]));
    let r = call(&app.router, Method::GET, "/setup/detect", Some(&t), None).await;
    let folders = r.json["folders"].as_array().unwrap();
    let find = |n: &str| folders.iter().find(|f| f["name"] == n);
    let films = find("Filme").unwrap_or_else(|| panic!("{}", r.json));
    assert_eq!(films["leftOut"], true, "offered, but not ticked");
    assert_eq!(films["videoCount"], 1, "only what no library has");
    assert!(find("Serien").is_none(), "nothing is left in there");

    // Ticked: the rest comes, and what came over is not there twice.
    let body = json!({"libraries": [
        {"path": media.join("Filme").display().to_string(), "name": "Rest", "kind": "movies"}]});
    let r = call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body),
    )
    .await;
    assert!(r.status.is_success(), "{:?}", r.json);
    let titles = |lib: &str| {
        let c = rusqlite::Connection::open(db_file(&s.cfg)).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        c.query_row(
            "SELECT count(*) FROM item i JOIN library l ON l.id = i.library_id \
             WHERE l.name = ?1 AND i.kind = 'movie' AND i.missing_since IS NULL",
            [lib],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    let read = |lib: &str| {
        let c = rusqlite::Connection::open(db_file(&s.cfg)).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        c.query_row(
            "SELECT last_scan_at IS NOT NULL FROM library WHERE name = ?1",
            [lib],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    };
    for _ in 0..200 {
        if read("Rest") && read("Kino") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!((titles("Kino"), titles("Rest")), (1, 1));
}

/// The language an import brought survives a reload of the wizard.
#[tokio::test(flavor = "multi_thread")]
async fn the_wizard_reads_the_language_back() {
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let get = || call(&app.router, Method::GET, "/setup/metadata", Some(&t), None);
    let r = get().await;
    assert_eq!(
        (r.status, &r.json["chosen"]),
        (StatusCode::OK, &json!(false))
    );
    let body = json!({"language": "de", "country": "DE"});
    call(
        &app.router,
        Method::PUT,
        "/setup/metadata",
        Some(&t),
        Some(body),
    )
    .await;
    assert_eq!(
        get().await.json,
        json!({"language": "de", "country": "DE", "chosen": true})
    );
}

/// The settings change the language long after the setup: titles that follow the server are asked for again, those of a
/// library with a language of its own are not.
#[tokio::test(flavor = "multi_thread")]
async fn the_language_changes_after_the_setup_and_only_what_follows_it_comes_again() {
    use engine_api_swiftly::SetupBackend;
    let s = site();
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let put = |l: &str, c: &str| {
        let body = json!({"language": l, "country": c});
        call(
            &app.router,
            Method::PUT,
            "/setup/metadata",
            Some(&t),
            Some(body),
        )
    };
    assert_eq!(put("de", "DE").await.status, StatusCode::OK);
    let r = call(&app.router, Method::POST, "/setup/complete", Some(&t), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(put("de", "AT").await.status, StatusCode::OK);
    let r = call(&app.router, Method::GET, "/setup/metadata", Some(&t), None).await;
    assert_eq!(
        r.json,
        json!({"language": "de", "country": "AT", "chosen": true})
    );

    let db = || {
        let c = rusqlite::Connection::open(db_file(&s.cfg)).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        c
    };
    // How many titles of a library there are, and how many of them wait to be asked for again.
    let titles = |lib: &str| -> (i64, i64) {
        db().query_row(
            "SELECT count(*), count(*) - count(i.metadata_at) FROM item i \
             JOIN library l ON l.id = i.library_id \
             WHERE l.name = ?1 AND i.kind IN ('movie', 'series')",
            [lib],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    for _ in 0..200 {
        if titles("Filme").0 == 2 && titles("Serien").0 == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Without the running server nothing else touches the titles.
    app.close();
    drop(app);
    let store = engine_db::Store::open(&db_file(&s.cfg), engine_db::DbOptions::default()).unwrap();
    let backend = engine_server::setup_backend::Backend::new(store.clone(), &s.cfg, &[7; 32]);
    db().execute_batch(
        "UPDATE item SET metadata_at = 1; UPDATE library SET language = 'en' WHERE name = 'Serien';",
    )
    .unwrap();
    backend.save_metadata("de", "CH", None).unwrap();
    assert_eq!((titles("Filme"), titles("Serien")), ((2, 0), (1, 0)));
    backend.save_metadata("fr", "CH", None).unwrap();
    assert_eq!((titles("Filme"), titles("Serien")), ((2, 2), (1, 0)));
    store.db().close();
}

/// Boot read the folder as shows; the person says films. It is read again without a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_a_new_kind_is_read_again_at_once() {
    let s = site();
    let media = s.tmp.path().join("media");
    touch(&media.join("Dokus/Natur/Season 01/Natur S01E01.mkv"));
    let app = boot_app(&s.cfg);
    let t = first_admin(&app.router, &s.cfg).await;
    let kinds = || {
        let c = rusqlite::Connection::open(db_file(&s.cfg)).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        let mut st = c
            .prepare("SELECT DISTINCT i.kind FROM item i JOIN library l ON l.id = i.library_id WHERE l.name = 'Dokus' AND i.missing_since IS NULL ORDER BY 1")
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .flatten()
            .collect::<Vec<_>>()
    };
    let read_as = |want: &'static str| {
        let kinds = &kinds;
        async move {
            for _ in 0..200 {
                if kinds().iter().any(|k| k == want) {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            false
        }
    };
    assert!(read_as("series").await, "boot read it: {:?}", kinds());
    // Not while boot is still busy: that scan notices the change itself.
    let done = || {
        rusqlite::Connection::open(db_file(&s.cfg))
            .unwrap()
            .query_row(
                "SELECT last_scan_at IS NOT NULL FROM library WHERE name = 'Dokus'",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
    };
    for _ in 0..200 {
        if done() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(done());
    let body = json!({"libraries": [
        {"path": media.join("Dokus").display().to_string(), "name": "Dokus", "kind": "movies"}]});
    call(
        &app.router,
        Method::PUT,
        "/setup/libraries",
        Some(&t),
        Some(body),
    )
    .await;
    assert!(read_as("movie").await, "{:?}", kinds());
}
