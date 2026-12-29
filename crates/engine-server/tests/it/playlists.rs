//! PL-1: playlists over Jellyfin and v1 on a real server and scanner; a playlist survives five
//! scans (files moved, one removed and back) and engine restarts; 10k entries load fast.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_core::{Core, CoreConfig, Repos, Session};
use engine_db::{DbOptions, Store};
use engine_domain::{
    Confidence, Device, Id, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary,
    NewUser, PlaylistMedia, Policy, UserRepo,
};
use engine_server::{App, Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
}

fn media(path: &Path, audio_only: bool, title: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y"]);
    if !audio_only {
        c.args([
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=160x120:rate=10",
        ]);
    }
    c.args(["-f", "lavfi", "-i", "sine=duration=1"]);
    if audio_only {
        c.args(["-c:a", "flac", "-metadata", &format!("title={title}")])
            .args(["-metadata", "artist=Band", "-metadata", "album=Road"]);
    } else {
        c.args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ]);
    }
    assert!(c.arg(path).status().unwrap().success());
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = if uri.starts_with("/swiftly") {
            b.header("authorization", format!("Bearer {t}"))
        } else {
            b.header("x-emby-token", t)
        };
    }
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

async fn login(app: &Router, user: &str, pw: &str) -> String {
    let auth = format!(r#"MediaBrowser Client="T", Device="M", DeviceId="d-{user}", Version="1""#);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header("authorization", auth)
        .header("content-type", "application/json")
        .body(Body::from(json!({"Username": user, "Pw": pw}).to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&b).unwrap();
    v["AccessToken"].as_str().unwrap().to_owned()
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

fn ids(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Id"].as_str().unwrap().to_owned())
        .collect()
}

fn entries(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["PlaylistItemId"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn playlists_work_over_jellyfin_and_survive_five_scans_and_restarts() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    media(
        &r.join("media/Movies/Big Test (2020)/Big Test (2020).mkv"),
        false,
        "",
    );
    media(
        &r.join("media/TV/Show/Season 01/Show S01E01.mkv"),
        false,
        "",
    );
    media(
        &r.join("media/TV/Show/Season 01/Show S01E02.mkv"),
        false,
        "",
    );
    media(&r.join("media/Music/Band/Road/01 - One.flac"), true, "One");
    media(&r.join("media/Music/Band/Road/02 - Two.flac"), true, "Two");
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let (movie, ep1, ep2, tracks);
    let (pl_video, pl_music, entry_ids);
    {
        let app = boot_with_key(&cfg, default_scanner(), None);
        wait_scan(&app).await;
        let rt = &app.router;
        let t = login(rt, "alice", "correct horse").await;
        let q = |kind: &str| format!("/Items?Recursive=true&IncludeItemTypes={kind}");
        movie = ids(&call(rt, Method::GET, &q("Movie"), Some(&t), None).await.1);
        let eps = ids(&call(rt, Method::GET, &q("Episode"), Some(&t), None).await.1);
        tracks = ids(&call(rt, Method::GET, &q("Audio"), Some(&t), None).await.1);
        (ep1, ep2) = (eps[0].clone(), eps[1].clone());
        assert_eq!(
            (movie.len(), eps.len(), tracks.len()),
            (1, 2, 2),
            "library scanned"
        );

        // Create (Jellyfin body form), the media type comes from the first item.
        let (st, b) = call(
            rt,
            Method::POST,
            "/Playlists",
            Some(&t),
            Some(json!({"Name": "Evening", "Ids": [movie[0], ep1, ep2]})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        pl_video = b["Id"].as_str().unwrap().to_owned();
        // Finamp form: query only, audio, then add by the album id (it opens into its tracks).
        let (st, b) = call(
            rt,
            Method::POST,
            &format!(
                "/Playlists?Name=Road%20mix&MediaType=Audio&Ids={}",
                tracks[0]
            ),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        pl_music = b["Id"].as_str().unwrap().to_owned();
        let (st, _) = call(
            rt,
            Method::POST,
            &format!("/Playlists/{pl_music}/Items?ids={}", tracks[1]),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        // A movie cannot join an audio list (Jellyfin skips it).
        call(
            rt,
            Method::POST,
            &format!("/Playlists/{pl_music}/Items?ids={}", movie[0]),
            Some(&t),
            None,
        )
        .await;
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_music}/Items"),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(b["TotalRecordCount"], 2);
        assert!(b["Items"][0]["UserData"].is_object());

        // Move, remove.
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_video}/Items"),
            Some(&t),
            None,
        )
        .await;
        let e = entries(&b);
        assert_eq!(e.len(), 3);
        let (st, _) = call(
            rt,
            Method::POST,
            &format!("/Playlists/{pl_video}/Items/{}/Move/0", e[2]),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_video}/Items"),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(entries(&b), [e[2].clone(), e[0].clone(), e[1].clone()]);
        let (st, _) = call(
            rt,
            Method::DELETE,
            &format!("/Playlists/{pl_video}/Items?EntryIds={}", e[1]),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        // Put it back at the end so the list is [last, first, again].
        call(
            rt,
            Method::POST,
            &format!("/Playlists/{pl_video}/Items?ids={ep2}"),
            Some(&t),
            None,
        )
        .await;
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_video}/Items"),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(b["TotalRecordCount"], 3);
        entry_ids = entries(&b);

        // Listing: Items, the view, the parent form; v1.
        let (_, b) = call(
            rt,
            Method::GET,
            "/Items?Recursive=true&IncludeItemTypes=Playlist",
            Some(&t),
            None,
        )
        .await;
        assert_eq!(b["TotalRecordCount"], 2);
        assert_eq!(b["Items"][0]["Type"], "Playlist");
        let (_, b) = call(rt, Method::GET, "/UserViews", Some(&t), None).await;
        let view = b["Items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["CollectionType"] == "playlists")
            .cloned()
            .unwrap();
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Items?ParentId={}", view["Id"].as_str().unwrap()),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(b["TotalRecordCount"], 2);
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Items?ParentId={pl_video}"),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(entries(&b), entry_ids);
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_video}"),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(b["ItemIds"].as_array().unwrap().len(), 3);

        // Owner only: another person sees nothing and gets 404.
        let (st, _) = call(
            rt,
            Method::POST,
            "/Users/New",
            Some(&t),
            Some(json!({"Name": "bob", "Password": "pw12345678"})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let bt = login(rt, "bob", "pw12345678").await;
        let (st, _) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_video}/Items"),
            Some(&bt),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, _) = call(
            rt,
            Method::DELETE,
            &format!("/Playlists/{pl_video}/Items?EntryIds={}", entry_ids[0]),
            Some(&bt),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (_, b) = call(
            rt,
            Method::GET,
            "/Items?IncludeItemTypes=Playlist",
            Some(&bt),
            None,
        )
        .await;
        assert_eq!(b["TotalRecordCount"], 0);
        app.close();
    }

    // Five more scans: the movie folder is renamed, an episode goes away for a round and comes back.
    for round in 0..5 {
        let names = [
            "Big Test (2020)",
            "Moved A",
            "Moved B",
            "Moved C",
            "Moved D",
            "Moved E",
        ];
        std::fs::rename(
            r.join("media/Movies").join(names[round]),
            r.join("media/Movies").join(names[round + 1]),
        )
        .unwrap();
        let ep_file = r.join("media/TV/Show/Season 01/Show S01E02.mkv");
        let parked = r.join("parked.mkv");
        if round == 2 {
            std::fs::rename(&ep_file, &parked).unwrap();
        }
        if round == 3 {
            std::fs::rename(&parked, &ep_file).unwrap();
        }
        let app = boot_with_key(&cfg, default_scanner(), None);
        wait_scan(&app).await;
        let rt = &app.router;
        let t = login(rt, "alice", "correct horse").await;
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/Playlists/{pl_video}/Items"),
            Some(&t),
            None,
        )
        .await;
        let shown = entries(&b);
        if round == 2 {
            assert_eq!(
                shown.len(),
                1,
                "both entries of the missing episode are hidden, not removed"
            );
        } else {
            assert_eq!(shown, entry_ids, "round {round}: same entries, same order");
        }
        let (_, b) = call(
            rt,
            Method::GET,
            &format!("/swiftly/v1/playlists/{pl_music}"),
            Some(&login_v1(rt).await),
            None,
        )
        .await;
        assert_eq!(b["total"], 2);
        app.close();
    }
}

async fn login_v1(app: &Router) -> String {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/swiftly/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"username": "alice", "password": "correct horse", "deviceId": "v1"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let v: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    v["token"].as_str().unwrap().to_owned()
}

fn upsert(library: Id, title: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{title}"),
        content_key: format!("name:movie:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

#[test]
fn ten_thousand_entries_load_fast() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
    let user = UserRepo::create(
        &store,
        NewUser {
            name: "alice".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "L".into(),
            kind: LibraryKind::Movies,
            roots: vec!["/m".into()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let batch: Vec<_> = (0..10_000)
        .map(|i| upsert(lib.id, &format!("Film {i:05}")))
        .collect();
    let item_ids = ItemRepo::upsert_batch(&store, batch).unwrap();
    let core = Core::new(
        Repos::from_one(store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    )
    .with_playlists(std::sync::Arc::new(store.clone()));
    let s = Session {
        device: Device {
            id: Id::from_bytes([9; 16]),
            user_id: user.id,
            device_id: "d".into(),
            name: "d".into(),
            app: "t".into(),
            app_version: "1".into(),
            token_hash: "h".into(),
            created_at: 1,
            last_seen_at: 1,
            last_ip: None,
            pin_login: false,
        },
        user,
    };
    let p = core
        .create_playlist(&s, "Big", Some(PlaylistMedia::Video), &item_ids)
        .unwrap();
    assert_eq!(p.entry_count, 10_000);
    let t = Instant::now();
    let page = core.playlist_items(&s, p.id, 0, 100).unwrap();
    let first = t.elapsed();
    let t = Instant::now();
    let all = core.playlist_item_ids(&s, p.id).unwrap();
    let ids_only = t.elapsed();
    eprintln!("PL-1 timing: 10k entries, first page of 100 = {first:?}, all ids = {ids_only:?}");
    assert_eq!(
        (page.total, page.items.len(), all.len()),
        (Some(10_000), 100, 10_000)
    );
    assert!(
        first < Duration::from_millis(500),
        "first page took {first:?}"
    );
    // Move and remove keep the order whole.
    let e = page.items[5].entry;
    core.move_playlist_entry(&s, p.id, e, 0).unwrap();
    assert_eq!(
        core.playlist_items(&s, p.id, 0, 1).unwrap().items[0].entry,
        e
    );
    core.remove_from_playlist(&s, p.id, &[e]).unwrap();
    assert_eq!(core.playlist(&s, p.id).unwrap().entry_count, 9_999);
}
