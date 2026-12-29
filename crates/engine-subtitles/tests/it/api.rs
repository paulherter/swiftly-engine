//! The OpenSubtitles client against a local fake server: parameters, ordering, login, download,
//! the daily quota, rate limits and the address guard. No network, no real key.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use engine_subtitles::fake::{Fake, Recorded, Reply};
use engine_subtitles::{Api, Creds, Query, Timing};
use serde_json::{Value, json};

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nHello\n";

fn api(base: &str) -> Api {
    Api::new(base, Timing::instant(), Box::new(|| 1_700_000_000_000))
}

fn anon() -> Creds {
    Creds {
        api_key: "KEY123".into(),
        username: None,
        password: None,
    }
}

fn user() -> Creds {
    Creds {
        api_key: "KEY123".into(),
        username: Some("alice".into()),
        password: Some("hunter2-secret".into()),
    }
}

fn result(id: u64, file: u64, lang: &str, downloads: u64, hash: bool) -> Value {
    json!({"id": id.to_string(), "type": "subtitle", "attributes": {
        "language": lang, "download_count": downloads, "moviehash_match": hash,
        "release": format!("Release.{id}"), "ratings": 7.5, "upload_date": "2024-01-02T03:04:05Z",
        "uploader": {"name": "uploader"}, "hearing_impaired": id == 3, "foreign_parts_only": false,
        "ai_translated": false, "machine_translated": false,
        "files": [{"file_id": file, "file_name": "x.srt"}]}})
}

/// A well-behaved service: login, search, download link, the file.
fn standard(req: &Recorded, downloads: &AtomicUsize) -> Reply {
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api/v1/login") => {
            if req.body.contains("wrong") {
                Reply::json(401, &json!({"message": "Invalid username/password"}))
            } else {
                Reply::json(
                    200,
                    &json!({"token": "tok-1", "user": {"remaining_downloads": 18}}),
                )
            }
        }
        // Like the real service: this one answers whatever the key is.
        ("GET", "/api/v1/infos/formats") => Reply::json(200, &json!({"data": {}})),
        // The key is looked at first, then the file number.
        ("POST", "/api/v1/download") if req.header("api-key") != Some("KEY123") => {
            Reply::json(403, &json!({"message": "You cannot consume this service"}))
        }
        ("POST", "/api/v1/download") if !req.body.contains("file_id") => {
            Reply::json(400, &json!({"message": "file_id is missing"}))
        }
        ("GET", "/api/v1/subtitles") => Reply::json(
            200,
            &json!({"total_count": 3, "data": [
                result(1, 101, "en", 50, false),
                result(2, 102, "pt-BR", 900, true),
                result(3, 103, "en", 700, false),
            ]}),
        ),
        ("POST", "/api/v1/download") => {
            downloads.fetch_add(1, Ordering::SeqCst);
            let host = req.header("host").unwrap_or("").to_owned();
            Reply::json(
                200,
                &json!({"link": format!("http://{host}/file/9"), "file_name": "x.srt",
                    "requests": 3, "remaining": 17, "reset_time": "23 hours and 56 minutes"}),
            )
        }
        ("GET", "/file/9") => Reply::bytes(200, SRT.as_bytes()),
        _ => Reply::bytes(404, b""),
    }
}

async fn standard_fake() -> (Fake, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = Arc::clone(&n);
    (Fake::start(move |r| standard(r, &n2)).await, n)
}

#[tokio::test]
async fn a_movie_search_sends_sorted_lowercase_parameters_and_orders_hash_matches_first() {
    let (fake, _) = standard_fake().await;
    let a = api(&fake.base);
    let q = Query {
        title: "Ignored".into(),
        imdb: Some("tt0133093".into()),
        tmdb: Some("603".into()),
        hash: Some("8E245D9679D31E12".into()),
        languages: vec!["eng".into(), "de".into(), "en".into()],
        ..Query::default()
    };
    let found = a.search(&anon(), &q).await.unwrap();
    let req = &fake.requests()[0];
    assert_eq!(
        req.query,
        "imdb_id=133093&languages=de%2Cen&moviehash=8e245d9679d31e12&type=movie"
    );
    assert_eq!(req.header("api-key"), Some("KEY123"));
    assert!(
        req.header("user-agent")
            .unwrap()
            .starts_with("Swiftly-Engine")
    );
    assert!(req.header("authorization").is_none());
    // The hash match first, then by downloads; the region of `pt-BR` is dropped.
    let ids: Vec<u64> = found.iter().map(|f| f.file_id).collect();
    assert_eq!(ids, [102, 103, 101]);
    assert!(found[0].hash_match);
    assert_eq!(found[0].language, "pt");
    assert!(found[1].hearing_impaired);
    assert_eq!(found[0].name, "Release.2");
}

#[tokio::test]
async fn an_episode_asks_with_the_series_id_season_and_episode_and_a_title_search_needs_no_id() {
    let (fake, _) = standard_fake().await;
    let a = api(&fake.base);
    let ep = Query {
        episode: true,
        tmdb: Some("1396".into()),
        season: Some(2),
        episode_no: Some(5),
        languages: vec!["fr".into()],
        ..Query::default()
    };
    a.search(&anon(), &ep).await.unwrap();
    let title = Query {
        title: "The Matrix".into(),
        year: Some(1999),
        languages: vec!["en".into()],
        ..Query::default()
    };
    a.search(&anon(), &title).await.unwrap();
    let seen = fake.requests();
    assert_eq!(
        seen[0].query,
        "episode_number=5&languages=fr&parent_tmdb_id=1396&season_number=2&type=episode"
    );
    assert_eq!(
        seen[1].query,
        "languages=en&query=The+Matrix&type=movie&year=1999"
    );
    let nothing = Query {
        languages: vec!["en".into()],
        ..Query::default()
    };
    assert!(a.search(&anon(), &nothing).await.is_err());
}

#[tokio::test]
async fn a_download_logs_in_once_sends_the_token_and_reads_the_quota() {
    let (fake, downloads) = standard_fake().await;
    let a = api(&fake.base);
    for _ in 0..2 {
        let d = a.download(&user(), 102).await.unwrap();
        assert_eq!(String::from_utf8(d.bytes).unwrap(), SRT);
        assert_eq!(d.remaining, Some(17));
    }
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    let seen = fake.requests();
    let logins = seen.iter().filter(|r| r.path == "/api/v1/login").count();
    assert_eq!(logins, 1, "the token is kept");
    let dl = seen.iter().find(|r| r.path == "/api/v1/download").unwrap();
    assert_eq!(dl.header("authorization"), Some("Bearer tok-1"));
    let body: Value = serde_json::from_str(&dl.body).unwrap();
    assert_eq!(body, json!({"file_id": 102, "sub_format": "srt"}));
    let q = a.quota();
    assert_eq!(q.remaining, Some(17));
    assert!(!q.blocked);
}

#[tokio::test]
async fn a_used_up_daily_quota_says_when_it_renews_and_stops_asking() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = Arc::clone(&calls);
    let fake = Fake::start(move |r| {
        if r.path == "/api/v1/download" {
            c2.fetch_add(1, Ordering::SeqCst);
            return Reply::json(
                406,
                &json!({"requests": 20, "remaining": 0, "message":
                "You have downloaded your allowed 20 subtitles for 24h.Your quota will be renewed in 23 hours and 56 minutes (2022-03-19 04:05:11 UTC)"}),
            );
        }
        Reply::bytes(404, b"")
    })
    .await;
    let a = api(&fake.base);
    let e = a.download(&anon(), 5).await.unwrap_err().to_string();
    assert!(e.contains("limit for today is used up"), "{e}");
    assert!(e.contains("23 hours and 56 minutes"), "{e}");
    assert!(a.quota().blocked);
    // The next try does not even reach the service.
    let e = a.download(&anon(), 5).await.unwrap_err().to_string();
    assert!(e.contains("used up"), "{e}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // A changed login clears the local block.
    a.forget_login();
    assert!(!a.quota().blocked);
}

#[tokio::test]
async fn a_short_rate_limit_is_waited_out_once_and_a_long_one_is_reported() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = Arc::clone(&hits);
    let fake = Fake::start(move |r| {
        if r.path != "/api/v1/subtitles" {
            return Reply::bytes(404, b"");
        }
        let n = h2.fetch_add(1, Ordering::SeqCst);
        match n {
            0 => Reply::bytes(429, b"").with_header("Retry-After", "0"),
            1 => Reply::json(200, &json!({"data": [result(1, 101, "en", 1, false)]})),
            _ => Reply::bytes(429, b"").with_header("Retry-After", "30"),
        }
    })
    .await;
    let a = api(&fake.base);
    let q = Query {
        imdb: Some("1".into()),
        languages: vec!["en".into()],
        ..Query::default()
    };
    assert_eq!(a.search(&anon(), &q).await.unwrap().len(), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let e = a.search(&anon(), &q).await.unwrap_err().to_string();
    assert!(e.contains("too many requests") && e.contains("30 s"), "{e}");
    assert_eq!(hits.load(Ordering::SeqCst), 3, "a long wait is not retried");
}

#[tokio::test]
async fn bad_logins_and_keys_get_plain_texts_that_never_hold_a_secret() {
    let (fake, _) = standard_fake().await;
    let a = api(&fake.base);
    let wrong = Creds {
        password: Some("wrong-password-123".into()),
        ..user()
    };
    let e = a.download(&wrong, 1).await.unwrap_err().to_string();
    assert!(e.contains("refused the login"), "{e}");
    for secret in ["wrong-password-123", "KEY123", "alice", "127.0.0.1"] {
        assert!(!e.contains(secret), "{e}");
    }
    let forbidden = Fake::start(|_| Reply::json(403, &json!({"message": "Invalid API key"}))).await;
    let e = api(&forbidden.base)
        .search(
            &anon(),
            &Query {
                imdb: Some("1".into()),
                languages: vec!["en".into()],
                ..Query::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("refused the API key") && !e.contains("KEY123"),
        "{e}"
    );
}

#[tokio::test]
async fn an_old_token_is_renewed_once() {
    let logins = Arc::new(AtomicUsize::new(0));
    let l2 = Arc::clone(&logins);
    let fake = Fake::start(move |r| match r.path.as_str() {
        "/api/v1/login" => {
            let n = l2.fetch_add(1, Ordering::SeqCst) + 1;
            Reply::json(200, &json!({"token": format!("tok-{n}")}))
        }
        "/api/v1/download" => {
            if r.header("authorization") == Some("Bearer tok-1") {
                Reply::json(401, &json!({"message": "expired"}))
            } else {
                let host = r.header("host").unwrap_or("").to_owned();
                Reply::json(
                    200,
                    &json!({"link": format!("http://{host}/file/1"), "remaining": 5}),
                )
            }
        }
        "/file/1" => Reply::bytes(200, SRT.as_bytes()),
        _ => Reply::bytes(404, b""),
    })
    .await;
    let a = api(&fake.base);
    let d = a.download(&user(), 7).await.unwrap();
    assert_eq!(d.bytes, SRT.as_bytes());
    assert_eq!(logins.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_download_link_to_a_forbidden_address_is_refused_before_any_request_to_it() {
    let fake = Fake::start(|r| {
        if r.path == "/api/v1/download" {
            Reply::json(
                200,
                &json!({"link": "http://169.254.169.254/latest/meta-data", "remaining": 5}),
            )
        } else {
            Reply::bytes(404, b"")
        }
    })
    .await;
    let e = api(&fake.base)
        .download(&anon(), 1)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("not usable"), "{e}");
    assert!(!e.contains("169.254"), "{e}");
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn a_binary_file_is_refused() {
    let fake = Fake::start(|r| match r.path.as_str() {
        "/api/v1/download" => {
            let host = r.header("host").unwrap_or("").to_owned();
            Reply::json(
                200,
                &json!({"link": format!("http://{host}/f"), "remaining": 5}),
            )
        }
        _ => Reply::bytes(200, &[0u8, 1, 2, 3, 0, 0]),
    })
    .await;
    let e = api(&fake.base)
        .download(&anon(), 1)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("not a subtitle"), "{e}");
}

#[tokio::test]
async fn the_check_reports_the_login_and_the_downloads_left() {
    let (fake, _) = standard_fake().await;
    let a = api(&fake.base);
    assert!(a.check(&anon()).await.unwrap().starts_with("Connected."));
    assert!(
        a.check(&user())
            .await
            .unwrap()
            .contains("18 downloads left")
    );
}

#[tokio::test]
async fn a_made_up_key_is_never_reported_as_connected() {
    let (fake, downloads) = standard_fake().await;
    let a = api(&fake.base);
    let made_up = Creds {
        api_key: "MADEUP".into(),
        ..anon()
    };
    let e = a.check(&made_up).await.unwrap_err().to_string();
    assert!(e.contains("refused the API key"), "{e}");
    // The check never spends one of the day's downloads.
    assert!(a.check(&anon()).await.is_ok());
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_service_in_trouble_is_no_good_key() {
    let fake = Fake::start(|_| Reply::bytes(503, b"")).await;
    assert!(api(&fake.base).check(&anon()).await.is_err());
}
