//! `SWIFTLY_MUSIC` on a server that already has music services in its database: off, Lidarr goes on and nothing calls Soulseek or
//! Usenet or changes what is stored for them; on again, all goes on.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_db::{DbOptions, Store};
use engine_domain::music_requests::{MusicRequest, MusicRequestKind, MusicRequestRepo};
use engine_domain::requests::RequestState;
use engine_domain::{Id, LibraryKind, LibraryRepo, NewLibrary, SettingRepo, UserRepo};
use engine_requests::crypto::Seal;
use engine_server::{Config, boot_with_key, default_scanner, requests};
use serde_json::{Value, json};

use super::livetv::{call, login};

fn config(r: &Path, music: bool) -> Config {
    Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        music,
        ..Config::default()
    }
}

/// A service that counts its calls. The answer is an empty SABnzbd; the others make nothing of it.
struct Service {
    url: String,
    calls: Arc<AtomicUsize>,
}

impl Service {
    async fn start() -> Service {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&calls);
        let app = axum::Router::new().fallback(move || {
            n.fetch_add(1, Ordering::SeqCst);
            async { axum::Json(json!({"queue": {"slots": []}, "history": {"slots": []}})) }
        });
        tokio::spawn(async move { axum::serve(l, app).await });
        Service { url, calls }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

const ROWS: [&str; 6] = [
    "music_requests.lidarr",
    "music_requests.slskd",
    "music_requests.usenet",
    "music.loudness",
    "music_requests.slskd.state",
    "music_requests.usenet.state",
];

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn stored(s: &Store) -> Vec<Option<Value>> {
    ROWS.iter()
        .map(|k| SettingRepo::get(s, k).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn off_only_lidarr_is_asked_nothing_else_changes_and_on_it_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media/music")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    // The first start makes the database and the account.
    let app = boot_with_key(&config(r, false), default_scanner(), None);
    app.close();
    drop(app);

    // An install that used music: all three ways connected, and work under way at every service.
    let (lidarr, slskd, prowlarr, sab) = (
        Service::start().await,
        Service::start().await,
        Service::start().await,
        Service::start().await,
    );
    let db = r.join("config/engine.db");
    let seal = Seal::new(&requests::load_master_key(&r.join("config")).unwrap());
    let key = |aad: &[u8]| -> String {
        seal.seal("test-key", aad)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    // For Lidarr one that waits and one it has; one that loads in slskd, one that loads in SABnzbd,
    // one Prowlarr is asked for next.
    let ids = [1, 2, 3, 4, 5].map(|n| Id::from_bytes([n; 16]));
    let mbid = |n: usize| format!("5b11f4ce-a62d-471e-81fc-a69a8278c7d{n}");
    let job = |n: usize, stage: &str, more: Value| {
        let mut j = json!({"stage": stage, "attempts": 0, "next_at": 0, "reason": "queued", "note": "",
            "created_at": 1, "progress_at": now(), "mbid": mbid(n)});
        j.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        j
    };
    let slskd_state = json!({"bad_users": {}, "jobs": {
        (ids[2].to_string()): job(2, "downloading", json!({"user": "erin",
            "files": [{"name": "Music\\OK Computer\\01.flac", "size": 1, "id": "t1"}]}))}});
    let usenet_state = json!({"bad_releases": {}, "quarantine": {}, "jobs": {
        (ids[3].to_string()): job(3, "downloading", json!({"nzo": "SABnzbd_nzo_1"})),
        (ids[4].to_string()): job(4, "wanted", json!({}))}});
    let (before_rows, before_requests) = {
        let s = Store::open(&db, DbOptions::default()).unwrap();
        let alice = UserRepo::by_name(&s, "alice").unwrap().unwrap().id;
        LibraryRepo::create(
            &s,
            NewLibrary {
                name: "Music".into(),
                kind: LibraryKind::Music,
                roots: vec![r.join("media/music")],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap();
        for (k, v) in [
            (
                ROWS[0],
                json!({"url": lidarr.url, "key": key(b"music-lidarr"), "qualityProfileId": 1,
                    "metadataProfileId": 1, "rootFolder": "/music", "monitor": "all",
                    "monitorNewItems": "all", "enabled": true}),
            ),
            (
                ROWS[1],
                json!({"url": slskd.url, "key": key(b"music-slskd"), "downloadsDir": "/downloads",
                    "mode": "fallback", "formats": ["flac"], "minSpeedKib": 0, "enabled": true}),
            ),
            (
                ROWS[2],
                json!({"prowlarrUrl": prowlarr.url, "prowlarrKey": key(b"music-usenet"),
                    "sabUrl": sab.url, "sabKey": key(b"music-usenet"), "completeDir": "/complete",
                    "category": "music", "formats": ["flac"], "afterTries": 1, "enabled": true}),
            ),
            (ROWS[3], json!(true)),
            (ROWS[4], slskd_state),
            (ROWS[5], usenet_state),
        ] {
            SettingRepo::set(&s, k, v, 1).unwrap();
        }
        for (n, id) in ids.into_iter().enumerate() {
            let state = match n {
                0 => RequestState::Approved,
                _ => RequestState::Processing,
            };
            let row = MusicRequest {
                id,
                user_id: alice,
                kind: MusicRequestKind::Album,
                mbid: mbid(n),
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
                state,
                approved_by: Some(alice),
                created_at: 1,
                updated_at: 1,
                error: None,
            };
            assert!(
                MusicRequestRepo::insert_unique(&s, &row).unwrap().is_none(),
                "a new row"
            );
        }
        let rows = ids.map(|i| MusicRequestRepo::get(&s, i).unwrap());
        let out = (stored(&s), rows);
        s.db().close();
        out
    };

    // Off, and Lidarr is switched off too: a start with every background job, long enough for several rounds.
    let lidarr_row = |on: bool| {
        let s = Store::open(&db, DbOptions::default()).unwrap();
        let mut v = SettingRepo::get(&s, ROWS[0]).unwrap().unwrap();
        v["enabled"] = json!(on);
        SettingRepo::set(&s, ROWS[0], v, 1).unwrap();
        s.db().close();
    };
    lidarr_row(false);
    let app = boot_with_key(&config(r, false), default_scanner(), None);
    app.start_background();
    let (_, t) = login(&app.router).await;
    let rights = "/swiftly/v1/music/requests/rights";
    let (st, v) = call(&app.router, Method::GET, rights, Some(&t), None).await;
    assert_eq!(
        (st, &v["code"]),
        (StatusCode::NOT_FOUND, &json!("music_not_set_up"))
    );
    let (_, sys) = call(&app.router, Method::GET, "/swiftly/v1/system", None, None).await;
    let names = sys["features"].as_array().unwrap();
    assert!(!names.contains(&json!("music-requests")), "{names:?}");
    assert!(names.contains(&json!("music-api")), "{names:?}");
    let (st, _) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/music",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "the own library is there");
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(
        [&lidarr, &slskd, &prowlarr, &sab].map(Service::calls),
        [0; 4],
        "nothing calls out"
    );
    app.close();
    drop(app);
    lidarr_row(true);
    {
        let s = Store::open(&db, DbOptions::default()).unwrap();
        assert_eq!(stored(&s), before_rows, "nothing stored changed");
        assert_eq!(
            ids.map(|i| MusicRequestRepo::get(&s, i).unwrap()),
            before_requests,
            "nothing ordered, nothing cancelled"
        );
        s.db().close();
    }

    // Off, with Lidarr on: the requests are there, it is asked, and what slskd and SABnzbd had under way stays untouched.
    let app = boot_with_key(&config(r, false), default_scanner(), None);
    app.start_background();
    let (_, t) = login(&app.router).await;
    let (st, v) = call(&app.router, Method::GET, rights, Some(&t), None).await;
    assert_eq!((st, &v["request"]), (StatusCode::OK, &json!(true)));
    let (_, sys) = call(&app.router, Method::GET, "/swiftly/v1/system", None, None).await;
    let names = sys["features"].as_array().unwrap();
    assert!(names.contains(&json!("music-requests")), "{names:?}");
    assert!(!names.contains(&json!("music-fetch")), "{names:?}");
    let t0 = Instant::now();
    while lidarr.calls() == 0 {
        assert!(t0.elapsed() < Duration::from_secs(30), "Lidarr is asked");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!([&slskd, &prowlarr, &sab].map(Service::calls), [0; 3]);
    app.close();
    drop(app);
    {
        let s = Store::open(&db, DbOptions::default()).unwrap();
        assert_eq!(stored(&s), before_rows, "nothing stored changed");
        for n in 2..5 {
            let now = MusicRequestRepo::get(&s, ids[n]).unwrap();
            assert_eq!(now, before_requests[n], "not Lidarr's business");
        }
        s.db().close();
    }

    // On again: the same database, and every service is asked (the proof that the silence above is the switch).
    let app = boot_with_key(&config(r, true), default_scanner(), None);
    app.start_background();
    let (_, t) = login(&app.router).await;
    let (st, v) = call(&app.router, Method::GET, rights, Some(&t), None).await;
    assert_eq!((st, &v["request"]), (StatusCode::OK, &json!(true)));
    let t0 = Instant::now();
    loop {
        let calls = [&lidarr, &slskd, &prowlarr, &sab].map(Service::calls);
        if calls.iter().all(|n| *n > 0) {
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "Lidarr, slskd, Prowlarr, SABnzbd: {calls:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_the_rows_without_music_leaves_the_music_rows_where_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let uri = "/swiftly/v1/admin/discover";
    let kinds = |v: &Value| -> Vec<String> {
        v["sliders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["kind"].as_str().unwrap().to_owned())
            .collect()
    };
    let order = ["newAlbums", "trending", "topArtists", "recentlyAdded"];

    let app = boot_with_key(&config(r, true), default_scanner(), None);
    let (_, t) = login(&app.router).await;
    let list = order.map(|k| json!({"kind": k, "enabled": true}));
    let body = Some(json!({"sliders": list}));
    let (st, v) = call(&app.router, Method::PATCH, uri, Some(&t), body).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    app.close();
    drop(app);

    // Off: the admin sees and saves only the other two.
    let app = boot_with_key(&config(r, false), default_scanner(), None);
    let (_, t) = login(&app.router).await;
    let (_, v) = call(&app.router, Method::GET, uri, Some(&t), None).await;
    assert_eq!(kinds(&v), ["trending", "recentlyAdded"]);
    let body = Some(json!({"sliders": v["sliders"]}));
    let (st, v) = call(&app.router, Method::PATCH, uri, Some(&t), body).await;
    assert_eq!((st, kinds(&v).len()), (StatusCode::OK, 2), "{v}");
    app.close();
    drop(app);

    let app = boot_with_key(&config(r, true), default_scanner(), None);
    let (_, t) = login(&app.router).await;
    let (_, v) = call(&app.router, Method::GET, uri, Some(&t), None).await;
    assert_eq!(kinds(&v), order);
    app.close();
}

/// The sealed copies are kept on every server, so their switch is there without `SWIFTLY_MUSIC` too, beside the music pages.
#[tokio::test(flavor = "multi_thread")]
async fn the_password_copies_are_switched_off_without_the_music_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let uri = "/swiftly/v1/admin/music/apps-password";
    let app = boot_with_key(&config(r, false), default_scanner(), None);
    let (_, t) = login(&app.router).await;
    let token = engine_api_opensubsonic::token_for("correct horse", "salty");
    let ping = format!("/rest/ping?u=alice&t={token}&s=salty&f=json");
    let (_, v) = call(&app.router, Method::GET, "/swiftly/v1/system", None, None).await;
    let names = v["features"].as_array().unwrap();
    assert!(names.contains(&json!("music-pages")), "{names:?}");
    assert!(!names.contains(&json!("music-requests")), "{names:?}");

    let (st, v) = call(&app.router, Method::GET, uri, Some(&t), None).await;
    assert_eq!((st, &v["enabled"]), (StatusCode::OK, &json!(true)), "{v}");
    let (_, v) = call(&app.router, Method::GET, &ping, None, None).await;
    assert_eq!(v["subsonic-response"]["status"], "ok", "{v}");

    let body = Some(json!({"enabled": false}));
    let (st, v) = call(&app.router, Method::PUT, uri, Some(&t), body).await;
    assert_eq!((st, &v["enabled"]), (StatusCode::OK, &json!(false)), "{v}");
    let (_, v) = call(&app.router, Method::GET, &ping, None, None).await;
    assert_eq!(v["subsonic-response"]["error"]["code"], 41, "{v}");
    let (st, _) = call(&app.router, Method::GET, uri, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    app.close();
    drop(app);

    let store = Store::open(&r.join("config/engine.db"), DbOptions::default()).unwrap();
    let kept = SettingRepo::get(&store, "subsonic.account_passwords").unwrap();
    assert_eq!(kept, Some(json!({})));
}
