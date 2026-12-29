//! SUBS-1: the Jellyfin routes of the OpenSubtitles plugin, built in: search by language,
//! download by id (the file becomes an external stream), the raw file route. Administrators
//! only; without an API key the search is an empty list.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_domain::UserRepo;
use engine_requests::crypto::Seal;
use engine_subtitles::fake::{Fake, Reply};
use engine_subtitles::{ConfigPatch, Subtitles, SubtitlesConfig, Timing};
use serde_json::json;

use crate::common::*;

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nHello jf\n";

#[tokio::test]
async fn the_plugin_routes_search_download_and_serve_the_file_the_jellyfin_way() {
    let mut w = world();
    let fake = Fake::start(|r| match r.path.as_str() {
        "/api/v1/subtitles" => Reply::json(
            200,
            &json!({"data": [{"id": "1", "attributes": {
                "language": "en", "download_count": 12, "moviehash_match": false,
                "release": "Movie.2020", "ratings": 8.0, "uploader": {"name": "up"},
                "files": [{"file_id": 101, "file_name": "a.srt"}]}}]}),
        ),
        "/api/v1/download" => {
            let host = r.header("host").unwrap_or("").to_owned();
            Reply::json(
                200,
                &json!({"link": format!("http://{host}/file/1"), "remaining": 3}),
            )
        }
        "/file/1" => Reply::bytes(200, SRT.as_bytes()),
        _ => Reply::bytes(404, b""),
    })
    .await;
    let svc = Subtitles::new(SubtitlesConfig {
        settings: Arc::new(w.repos.clone()),
        seal: Seal::new(b"k"),
        clock: Arc::new(|| 1_000),
        base_url: Some(fake.base.clone()),
        timing: Timing::instant(),
    });
    w.app = w.app.clone().layer(Extension(svc.clone()));
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let admin = w.login("alice").await;
    let bob = w.login("bob").await;
    let sess = w.core.authenticate(&admin, None).unwrap();
    let movie = w.movie.to_string();
    let search = format!("/Items/{movie}/RemoteSearch/Subtitles/eng");

    // Off until a key is entered: an empty list, no call.
    let r = w.send(get(&search).token(&admin)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), json!([]));
    assert!(fake.requests().is_empty());

    svc.configure(
        &sess,
        ConfigPatch {
            api_key: Some("KEYKEYKEY1".into()),
            ..ConfigPatch::default()
        },
    )
    .unwrap();
    assert_eq!(
        w.send(get(&search).token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.send(get(&search).token(&admin)).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let hit = &r.json()[0];
    assert_eq!(hit["ThreeLetterISOLanguageName"], "eng");
    assert_eq!(hit["Id"], "os.en.-.101");
    assert_eq!(hit["ProviderName"], "OpenSubtitles");
    assert_eq!(hit["Format"], "srt");
    assert_eq!(hit["Author"], "up");
    assert_eq!(hit["DownloadCount"], 12);
    assert_eq!(hit["IsHashMatch"], false);

    // Download answers 204 and the file becomes an external stream of the movie.
    let dl = format!("/Items/{movie}/RemoteSearch/Subtitles/os.en.-.101");
    assert_eq!(
        w.send(get(&dl).method(Method::POST).token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let r = w.send(get(&dl).method(Method::POST).token(&admin)).await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let saved = w.root.join("movies").join("Movie (2020).en.srt");
    assert_eq!(std::fs::read_to_string(saved).unwrap(), SRT);
    let view = w.core.item(&sess, w.movie).unwrap();
    let n: usize = view.sources.iter().map(|s| s.external.len()).sum();
    assert_eq!(n, 1);
    let vtt = w
        .core
        .subtitle_at(&sess, w.movie, None, 3, None)
        .unwrap()
        .text;
    assert!(vtt.contains("Hello jf"));

    // The raw file route and its refusals.
    let raw = w
        .send(get("/Providers/Subtitles/Subtitles/os.en.-.101").token(&admin))
        .await;
    assert_eq!(raw.status, StatusCode::OK);
    assert_eq!(String::from_utf8_lossy(&raw.body), SRT);
    assert_eq!(
        w.send(get("/Providers/Subtitles/Subtitles/os.en.-.101").token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let bad = w
        .send(
            get("/Items/x/RemoteSearch/Subtitles/not-an-id")
                .method(Method::POST)
                .token(&admin),
        )
        .await;
    assert!(bad.status.is_client_error());
}
