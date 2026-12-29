//! The background round of requests in the running server.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use engine_domain::requests::{Request, RequestKind, RequestRepo, RequestState};
use engine_domain::{Id, UserRepo};
use engine_server::{Config, boot_with_key, default_scanner};

// Seen with a real Seerr and Radarr: a request that came over in the middle of its download has no number in Radarr. The scan
// finds the file and says so, a second later TMDB tells which film it is, and that second step says nothing. The request
// stayed "processing" until something else came into the library.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_a_service_is_fulfilled_when_the_film_is_known_only_after_the_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let app = boot_with_key(
        &Config {
            config_dir: r.join("config"),
            cache_dir: r.join("cache"),
            media_dir: r.join("media"),
            ffprobe: "ffprobe".into(),
            ffmpeg: "ffmpeg".into(),
            admin_user: Some("alice".into()),
            admin_password: Some("correct horse".into()),
            discovery: false,
            ..Config::default()
        },
        default_scanner(),
        None,
    );
    app.start_background();
    // The first round and the first scan are over.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let store = app.store().unwrap().clone();
    let alice = UserRepo::by_name(&store, "alice").unwrap().unwrap().id;
    let id = Id::from_bytes([7; 16]);
    let row = Request {
        id,
        user_id: alice,
        kind: RequestKind::Movie,
        is_4k: false,
        tmdb_id: Some(27_205),
        tvdb_id: None,
        title: "Inception".into(),
        year: Some(2010),
        poster: None,
        state: RequestState::Processing,
        approved_by: Some(alice),
        arr_service_id: None,
        arr_id: None,
        profile_id: None,
        root_folder: None,
        tags: Vec::new(),
        series_type: None,
        language_profile_id: None,
        progress: None,
        created_at: 1,
        updated_at: 1,
        error: None,
        seasons: Vec::new(),
    };
    RequestRepo::insert(&store, &row).unwrap();
    // The film and its TMDB number, written without an event as the metadata pass does it.
    store
        .db()
        .write_blocking(|tx| {
            let c = tx.conn();
            let p = |n: u8| vec![n; 16];
            c.execute("INSERT INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'L','movies','[]',0,'idle')", rusqlite::params![p(200)]).unwrap();
            c.execute("INSERT INTO dir(id,library_id,path,seen_at) VALUES (?1,?2,'/d',0)", rusqlite::params![p(201), p(200)]).unwrap();
            c.execute("INSERT INTO item(id,library_id,kind,logical_key,content_key,title,sort_title,confidence,added_at,modified_at) VALUES (?1,?2,'movie','i','i','i','i','high',0,0)", rusqlite::params![p(202), p(200)]).unwrap();
            c.execute("INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) VALUES (?1,?2,'i.mkv',1,1,'video',?3)", rusqlite::params![p(203), p(201), p(202)]).unwrap();
            c.execute("INSERT INTO provider_ref(item_id,provider,external_id) VALUES (?1,'tmdb','27205')", rusqlite::params![p(202)]).unwrap();
            Ok(())
        })
        .unwrap();
    let t0 = Instant::now();
    while RequestRepo::get(&store, id).unwrap().state != RequestState::Available {
        assert!(
            t0.elapsed() < Duration::from_secs(45),
            "one round of 30 s is enough"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    app.close();
}
