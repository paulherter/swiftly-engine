//! SUBS-1: OpenSubtitles as a built-in source. The settings are admin only and secrets come out
//! masked; a search carries the file hash and the ids; a download lands next to the media or in
//! the engine folder and shows up as an external subtitle stream; the daily quota gives a clear
//! text. A local fake server stands in for the service (no network, no real key).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_domain::SettingRepo;
use engine_requests::crypto::Seal;
use engine_subtitles::fake::{Fake, Recorded, Reply};
use engine_subtitles::{Subtitles, SubtitlesConfig, Timing};
use serde_json::{Value, json};

use crate::common::{World, get, world};

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nHello from the fake\n";
const KEY: &str = "ABCDEFGHIJKLMNOP";
const PASS: &str = "hunter2-secret";

fn service(w: &World, fake: &Fake) -> Subtitles {
    Subtitles::new(SubtitlesConfig {
        settings: Arc::new(w.repos.clone()),
        seal: Seal::new(b"test-master-key"),
        clock: Arc::new(|| 1_000),
        base_url: Some(fake.base.clone()),
        timing: Timing::instant(),
    })
}

fn good(req: &Recorded, quota_left: &AtomicUsize) -> Reply {
    match req.path.as_str() {
        "/api/v1/infos/formats" => Reply::json(200, &json!({"data": {}})),
        "/api/v1/login" => Reply::json(
            200,
            &json!({"token": "tok", "user": {"remaining_downloads": 9}}),
        ),
        "/api/v1/subtitles" => Reply::json(
            200,
            &json!({"data": [{"id": "1", "attributes": {
                "language": "en", "download_count": 12, "moviehash_match": true,
                "release": "Movie.2020.1080p", "files": [{"file_id": 101, "file_name": "a.srt"}]}},
                {"id": "2", "attributes": {
                "language": "de", "download_count": 3, "hearing_impaired": true,
                "release": "Movie.de", "files": [{"file_id": 102, "file_name": "b.srt"}]}}]}),
        ),
        // Like the real service: the key is looked at first, then the file number; neither spends a download.
        "/api/v1/download" if req.header("api-key").is_some_and(|k| k.starts_with("eyJ")) => {
            Reply::json(403, &json!({"message": "You cannot consume this service"}))
        }
        "/api/v1/download" if !req.body.contains("file_id") => {
            Reply::json(400, &json!({"message": "file_id is missing"}))
        }
        "/api/v1/download" => {
            if quota_left.load(Ordering::SeqCst) == 0 {
                return Reply::json(
                    406,
                    &json!({"message": "You have downloaded your allowed 20 subtitles for 24h.Your quota will be renewed in 5 hours and 10 minutes (2030-01-01 00:00:00 UTC)"}),
                );
            }
            quota_left.fetch_sub(1, Ordering::SeqCst);
            let host = req.header("host").unwrap_or("").to_owned();
            Reply::json(
                200,
                &json!({"link": format!("http://{host}/file/1"), "remaining": 8}),
            )
        }
        "/file/1" => Reply::bytes(200, SRT.as_bytes()),
        _ => Reply::bytes(404, b""),
    }
}

async fn setup(left: usize) -> (World, Fake, String, String) {
    let mut w = world();
    let counter = Arc::new(AtomicUsize::new(left));
    let c2 = Arc::clone(&counter);
    let fake = Fake::start(move |r| good(r, &c2)).await;
    w.app = w.app.clone().layer(Extension(service(&w, &fake)));
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    (w, fake, root, bob)
}

async fn put(w: &World, token: &str, body: Value) -> crate::common::Resp {
    w.send(
        get("/admin/subtitles")
            .method(Method::PUT)
            .json(body)
            .token(token),
    )
    .await
}

fn text(r: &crate::common::Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

#[tokio::test]
async fn the_settings_are_for_administrators_and_secrets_never_come_back() {
    let (w, _fake, root, bob) = setup(5).await;
    assert_eq!(
        w.send(get("/admin/subtitles").token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(&w, &bob, json!({"apiKey": KEY})).await.status,
        StatusCode::FORBIDDEN
    );
    let off = w.send(get("/admin/subtitles").token(&root)).await.json();
    assert_eq!(off["configured"], false);
    assert_eq!(off["location"], "media");

    let r = put(
        &w,
        &root,
        json!({"apiKey": KEY, "username": "alice", "password": PASS, "location": "data"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let on = r.json();
    assert_eq!(on["configured"], true);
    assert_eq!(on["apiKeyMasked"], "AB…OP");
    assert_eq!(on["usernameMasked"], "a…");
    assert_eq!(on["hasPassword"], true);
    assert_eq!(on["location"], "data");
    for secret in [KEY, PASS, "alice"] {
        assert!(!text(&r).contains(secret), "{}", text(&r));
    }
    let again = text(&w.send(get("/admin/subtitles").token(&root)).await);
    for secret in [KEY, PASS, "alice"] {
        assert!(!again.contains(secret), "{again}");
    }
    // At rest the three are sealed.
    let stored = SettingRepo::get(&w.repos, "subtitles.opensubtitles")
        .unwrap()
        .unwrap()
        .to_string();
    for secret in [KEY, PASS, "alice"] {
        assert!(!stored.contains(secret), "{stored}");
    }

    // Bad input: a key with odd characters, a user name without the password, a bad place.
    assert_eq!(
        put(&w, &root, json!({"apiKey": "a b!"})).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put(&w, &root, json!({"username": ""})).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put(&w, &root, json!({"location": "elsewhere"}))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    // The test button asks the service and says what it found.
    let t = w
        .send(
            get("/admin/subtitles/test")
                .method(Method::POST)
                .token(&root),
        )
        .await;
    assert_eq!(t.status, StatusCode::OK);
    assert_eq!(t.json()["ok"], true);
    assert!(
        t.json()["message"]
            .as_str()
            .unwrap()
            .contains("9 downloads left")
    );

    // Switching it off forgets everything.
    let r = w
        .send(get("/admin/subtitles").method(Method::DELETE).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let off = w.send(get("/admin/subtitles").token(&root)).await.json();
    assert_eq!(off["configured"], false);
    assert!(
        SettingRepo::get(&w.repos, "subtitles.opensubtitles")
            .unwrap()
            .is_none()
    );
}

fn big_movie(w: &World) -> std::path::PathBuf {
    let p = w.root.join("movies").join("Movie (2020).mkv");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&p, data).unwrap();
    p
}

#[tokio::test]
async fn nothing_works_before_an_api_key_and_only_administrators_search() {
    let (w, fake, root, bob) = setup(5).await;
    let uri = format!("/items/{}/subtitles/search?language=en", w.movie);
    let r = w.send(get(&uri).token(&root)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(text(&r).contains("OpenSubtitles is off"), "{}", text(&r));
    put(&w, &root, json!({"apiKey": KEY})).await;
    // Saving asked whether the key is good.
    let before = fake.requests().len();
    assert_eq!(
        w.send(get(&uri).token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fake.requests().len(),
        before,
        "no call without an administrator"
    );
    let r = w
        .send(get(&format!("/items/{}/subtitles/search?language=zz9", w.movie)).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_search_carries_the_hash_and_the_ids_and_a_download_becomes_an_external_stream() {
    let (w, fake, root, _bob) = setup(5).await;
    let video = big_movie(&w);
    put(&w, &root, json!({"apiKey": KEY})).await;
    let r = w
        .send(
            get(&format!(
                "/items/{}/subtitles/search?language=eng,de",
                w.movie
            ))
            .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let results = r.json()["results"].as_array().unwrap().clone();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["subtitleId"], "os.en.-.101");
    assert_eq!(results[0]["language3"], "eng");
    assert_eq!(results[0]["hashMatch"], true);
    assert_eq!(results[1]["subtitleId"], "os.de.h.102");
    assert_eq!(results[1]["hearingImpaired"], true);
    let hash = engine_subtitles::moviehash(&mut std::fs::File::open(&video).unwrap())
        .unwrap()
        .unwrap();
    let asked = fake
        .requests()
        .into_iter()
        .find(|q| q.path == "/api/v1/subtitles")
        .unwrap();
    assert_eq!(
        asked.query,
        format!("languages=de%2Cen&moviehash={hash}&tmdb_id=603&type=movie")
    );
    assert!(!asked.query.contains(KEY));

    // Download: the file lands beside the video.
    let sess = w.session(&root);
    let pick = |id: &str| json!({"subtitleId": id});
    let r = w
        .send(
            get(&format!("/items/{}/subtitles", w.movie))
                .method(Method::POST)
                .json(pick("os.en.-.101"))
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.json()["saved"]["name"], "Movie (2020).en.srt");
    assert_eq!(r.json()["saved"]["location"], "media");
    assert!(
        !text(&r).contains(w.root.to_str().unwrap()),
        "no folder in the answer"
    );
    let saved = w.root.join("movies").join("Movie (2020).en.srt");
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), SRT);
    let r = w
        .send(
            get(&format!("/items/{}/subtitles", w.movie))
                .method(Method::POST)
                .json(pick("os.de.h.102"))
                .token(&root),
        )
        .await;
    assert_eq!(r.json()["saved"]["name"], "Movie (2020).de.sdh.srt");

    // Both show up as external streams after the probed ones (index 3 and up).
    let vtt: Vec<String> = (3..5)
        .map(|i| {
            w.core
                .subtitle_at(&sess, w.movie, None, i, None)
                .unwrap()
                .text
        })
        .collect();
    assert!(
        vtt.iter()
            .all(|t| t.starts_with("WEBVTT") && t.contains("Hello from the fake"))
    );
    let view = w.core.item(&sess, w.movie).unwrap();
    let langs: Vec<_> = view
        .sources
        .iter()
        .flat_map(|s| {
            s.external
                .iter()
                .map(|e| (e.language.clone(), e.hearing_impaired))
        })
        .collect();
    assert_eq!(
        langs,
        [
            (Some("de".to_owned()), true),
            (Some("en".to_owned()), false)
        ]
    );

    // A made-up id is refused before any call.
    let before = fake.requests().len();
    let r = w
        .send(
            get(&format!("/items/{}/subtitles", w.movie))
                .method(Method::POST)
                .json(pick("../../etc/passwd"))
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(fake.requests().len(), before);
}

#[tokio::test]
async fn an_episode_asks_with_its_series_and_the_data_folder_keeps_the_media_untouched() {
    let (w, fake, root, _bob) = setup(5).await;
    put(&w, &root, json!({"apiKey": KEY, "location": "data"})).await;
    w.send(get(&format!("/items/{}/subtitles/search?language=en", w.ep1)).token(&root))
        .await;
    let asked = fake
        .requests()
        .into_iter()
        .find(|q| q.path == "/api/v1/subtitles")
        .unwrap();
    assert_eq!(
        asked.query,
        "episode_number=1&languages=en&parent_tmdb_id=603&season_number=1&type=episode"
    );
    let r = w
        .send(
            get(&format!("/items/{}/subtitles", w.ep1))
                .method(Method::POST)
                .json(json!({"subtitleId": "os.en.-.101"}))
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.json()["saved"]["location"], "data");
    let kept = w
        .root
        .join("subtitles")
        .join(w.ep1_file.to_string())
        .join("S01E01.en.srt");
    assert!(kept.exists());
    assert!(!w.root.join("shows").join("S01E01.en.srt").exists());
    let sess = w.session(&root);
    let t = w
        .core
        .subtitle_at(&sess, w.ep1, None, 3, None)
        .unwrap()
        .text;
    assert!(t.contains("Hello from the fake"));
}

#[tokio::test]
async fn a_used_up_quota_is_said_plainly_and_nothing_is_written() {
    let (w, fake, root, _bob) = setup(0).await;
    put(&w, &root, json!({"apiKey": KEY})).await;
    let post = |id: &str| {
        get(&format!("/items/{}/subtitles", w.movie))
            .method(Method::POST)
            .json(json!({"subtitleId": id}))
            .token(&root)
    };
    let r = w.send(post("os.en.-.101")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let msg = r.json()["message"].as_str().unwrap().to_owned();
    assert!(msg.contains("download limit for today is used up"), "{msg}");
    assert!(msg.contains("5 hours and 10 minutes"), "{msg}");
    let calls = fake.requests().len();
    // The second try does not reach the service.
    let r = w.send(post("os.en.-.101")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(fake.requests().len(), calls);
    assert!(!w.root.join("movies").join("Movie (2020).en.srt").exists());
    // The settings show the block.
    let st = w.send(get("/admin/subtitles").token(&root)).await.json();
    assert_eq!(st["quota"]["blocked"], true);
    assert_eq!(st["quota"]["resetsIn"], "5 hours and 10 minutes");
}

#[tokio::test]
async fn a_key_with_dots_is_saved_and_a_login_token_in_its_place_is_not() {
    let (w, _fake, root, _bob) = setup(5).await;
    let key = "aB3.dE5-fG7_hI9.jK1".repeat(8);
    let r = put(&w, &root, json!({"apiKey": key})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.json()["configured"], true);
    assert!(!text(&r).contains(&key));
    let kept = SettingRepo::get(&w.repos, "subtitles.opensubtitles").unwrap();

    let token = "eyJhbGciOiJIUzI1NiJ9.eyJpc3MiOiJtYWRlLXVwIn0.bWFkZS11cA";
    let r = put(&w, &root, json!({"apiKey": token})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        text(&r).contains("refused the API key") && text(&r).contains("API consumers"),
        "{}",
        text(&r)
    );
    assert!(!text(&r).contains(token));
    assert_eq!(
        SettingRepo::get(&w.repos, "subtitles.opensubtitles").unwrap(),
        kept,
        "the good key stays"
    );
}

#[tokio::test]
async fn a_key_nobody_could_ask_about_is_not_saved() {
    let mut w = world();
    let fake = Fake::start(|_| Reply::bytes(500, b"")).await;
    w.app = w.app.clone().layer(Extension(service(&w, &fake)));
    let root = w.login("root").await;
    let r = put(&w, &root, json!({"apiKey": KEY})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(text(&r).contains("nothing was saved"), "{}", text(&r));
    let now = w.send(get("/admin/subtitles").token(&root)).await.json();
    assert_eq!(now["configured"], false);
}

#[tokio::test]
async fn a_download_never_replaces_a_subtitle_that_is_already_there() {
    let (w, _fake, root, _bob) = setup(5).await;
    put(&w, &root, json!({"apiKey": KEY})).await;
    let own = w.root.join("movies").join("Movie (2020).en.srt");
    let mine = "1\n00:00:01,000 --> 00:00:02,000\nCorrected by hand\n";
    std::fs::write(&own, mine).unwrap();
    let load = || async {
        let r = w
            .send(
                get(&format!("/items/{}/subtitles", w.movie))
                    .method(Method::POST)
                    .json(json!({"subtitleId": "os.en.-.101"}))
                    .token(&root),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    };
    load().await;
    assert_eq!(std::fs::read_to_string(&own).unwrap(), mine);
    let second = w.root.join("movies").join("Movie (2020).en.2.srt");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), SRT);
    // The same one again is there already.
    load().await;
    assert!(!w.root.join("movies").join("Movie (2020).en.3.srt").exists());
    let view = w.core.item(&w.session(&root), w.movie).unwrap();
    let english = view.sources[0].external.iter();
    let english = english.filter(|e| e.language.as_deref() == Some("en"));
    assert_eq!(english.count(), 2);
}

#[tokio::test]
async fn downloads_at_the_same_moment_all_arrive_under_their_own_name() {
    let (w, _fake, root, _bob) = setup(5).await;
    let target = w
        .core
        .subtitle_target(&w.session(&root), w.movie, None)
        .unwrap();
    let texts: Vec<String> = (0..12)
        .map(|i| format!("{SRT}{i}\n").repeat(2000))
        .collect();
    let start = std::sync::Barrier::new(texts.len());
    let mut names: Vec<std::path::PathBuf> = std::thread::scope(|s| {
        let all: Vec<_> = texts
            .iter()
            .map(|t| {
                s.spawn(|| {
                    start.wait();
                    let to = engine_core::subs_remote::SubLocation::NextToMedia;
                    let (path, _) = w
                        .core
                        .save_subtitle(&target, "en", false, false, t.as_bytes(), to)
                        .unwrap();
                    assert!(std::fs::read_to_string(&path).unwrap() == *t, "{path:?}");
                    path
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    names.sort();
    names.dedup();
    assert_eq!(names.len(), texts.len());
    let left = std::fs::read_dir(w.root.join("movies")).unwrap().flatten();
    let left = left.filter(|e| e.file_name().to_string_lossy().ends_with(".part"));
    assert_eq!(left.count(), 0);
}

/// A film folder nobody may write to is no error: the file goes to the engine's own folder and belongs to the film.
#[cfg(unix)]
#[tokio::test]
async fn a_locked_film_folder_sends_the_subtitle_to_the_engines_own_folder() {
    use std::os::unix::fs::PermissionsExt;
    let (w, _fake, root, _bob) = setup(5).await;
    put(&w, &root, json!({"apiKey": KEY})).await;
    let movies = w.root.join("movies");
    let lock = |mode| std::fs::set_permissions(&movies, std::fs::Permissions::from_mode(mode));
    lock(0o555).unwrap();
    if std::fs::write(movies.join("probe"), "x").is_ok() {
        lock(0o755).unwrap();
        return; // root writes everywhere
    }
    let r = w
        .send(
            get(&format!("/items/{}/subtitles", w.movie))
                .method(Method::POST)
                .json(json!({"subtitleId": "os.en.-.101"}))
                .token(&root),
        )
        .await;
    lock(0o755).unwrap();
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert!(!movies.join("Movie (2020).en.srt").exists());
    let view = w.core.item(&w.session(&root), w.movie).unwrap();
    let english = view.sources[0].external.iter();
    let english = english.filter(|e| e.language.as_deref() == Some("en"));
    assert_eq!(english.count(), 1, "the film has it all the same");
}

#[tokio::test]
async fn a_subtitle_file_of_ones_own_is_saved_without_opensubtitles() {
    let (w, _fake, root, bob) = setup(5).await;
    big_movie(&w);
    let send = |who: String, lang: &str, body: &'static [u8]| {
        let url = format!("/items/{}/subtitles/file?language={lang}", w.movie);
        let app = w.app.clone();
        async move {
            let req = axum::http::Request::post(url)
                .header("authorization", format!("Bearer {who}"))
                .body(axum::body::Body::from(body))
                .unwrap();
            tower::ServiceExt::oneshot(app, req).await.unwrap().status()
        }
    };
    assert_eq!(
        send(root.clone(), "de", SRT.as_bytes()).await,
        StatusCode::OK
    );
    let ass = b"[Script Info]\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi\n";
    assert_eq!(send(root.clone(), "en", ass).await, StatusCode::OK);
    let at = |n: &str| w.root.join("movies").join(n);
    assert_eq!(
        std::fs::read(at("Movie (2020).de.srt")).unwrap(),
        SRT.as_bytes()
    );
    assert_eq!(std::fs::read(at("Movie (2020).en.ass")).unwrap(), ass);
    let view = w.core.item(&w.session(&root), w.movie).unwrap();
    assert_eq!(view.sources[0].external.len(), 2);

    for bad in [&b"just a letter"[..], b"", b"MZ\x00\x01 00:01 --> 00:02"] {
        assert_eq!(send(root.clone(), "de", bad).await, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        send(root, "../x", SRT.as_bytes()).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(send(bob, "de", SRT.as_bytes()).await, StatusCode::FORBIDDEN);
}
