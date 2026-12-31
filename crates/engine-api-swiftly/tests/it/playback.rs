//! Playback plan, signed file URLs, search and revocation (ARCHITECTURE.md 2.7a,
//! SECURITY.md 2.9 and 2.15, SEC-10, SEC-39, SEC-40, SEC-59, SEC-87).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{Resp, World, get, item, world};
use engine_domain::{
    FileRepo, Id, ItemKind, ItemRepo, ItemUpsert, ParentRef, SyncChange, UserItemData,
    UserItemDataRepo,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn caps() -> Value {
    json!({
        "containers": ["matroska", "mp4"],
        "videoCodecs": ["h264", "hevc"],
        "audioCodecs": ["aac", "eac3"],
        "subtitles": ["subrip"],
        "maxHeight": 2160,
        "hdr": true,
        "dv": false
    })
}

async fn post(w: &World, uri: &str, token: &str, body: Value) -> Resp {
    w.send(get(uri).method(Method::POST).token(token).json(body))
        .await
}

/// `(play session id, url relative to the test router)` from a plan for `item`.
async fn plan(w: &World, token: &str, item: Id) -> (String, String) {
    let r = post(
        w,
        "/playback/plan",
        token,
        json!({"itemId": item.to_string(), "capabilities": caps()}),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.json();
    let url = v["url"].as_str().unwrap().replacen("/swiftly/v1", "", 1);
    (v["playSessionId"].as_str().unwrap().to_owned(), url)
}

async fn fetch(w: &World, url: &str) -> Resp {
    w.send(get(url)).await
}

fn flip_last(s: &str) -> String {
    let mut c: Vec<char> = s.chars().collect();
    let last = c.pop().unwrap();
    c.push(if last == 'A' { 'B' } else { 'A' });
    c.into_iter().collect()
}

#[tokio::test]
async fn a_plan_url_serves_the_file_without_a_token() {
    let w = world();
    let t = w.login("alice").await;
    let (_, url) = plan(&w, &t, w.movie).await;
    let r = fetch(&w, &url).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, common::bytes_of(common::MOVIE_SIZE));
}

#[tokio::test]
async fn a_signed_subtitle_url_serves_vtt_of_the_sessions_own_file_only() {
    let w = world();
    std::fs::write(
        w.root.join("movies/Movie (2020).en.srt"),
        "1\n00:00:01,500 --> 00:00:03,000\nHello\n",
    )
    .unwrap();
    let t = w.login("alice").await;
    let (id, url) = plan(&w, &t, w.movie).await;
    let sig = url.split_once("?sig=").unwrap().1;
    // The probed streams are 0..=2; the file next to the video is stream 3.
    let r = fetch(&w, &format!("/play/{id}/subs/3.vtt?sig={sig}")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.headers["content-type"], "text/vtt; charset=utf-8");
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    assert!(
        String::from_utf8(r.body)
            .unwrap()
            .contains("00:00:01.500 --> 00:00:03.000\nHello")
    );
    // Wrong signature, no signature, another extension, an index the file does not have.
    for uri in [
        format!("/play/{id}/subs/3.vtt?sig={}", flip_last(sig)),
        format!("/play/{id}/subs/3.vtt"),
    ] {
        assert_eq!(
            fetch(&w, &uri).await.status,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    for uri in [
        format!("/play/{id}/subs/3.exe?sig={sig}"),
        format!("/play/{id}/subs/99.vtt?sig={sig}"),
        format!("/play/{id}/subs/0.vtt?sig={sig}"),
    ] {
        assert!(fetch(&w, &uri).await.status.is_client_error(), "{uri}");
    }
}

#[tokio::test]
async fn ass_sup_and_font_routes_need_the_signature_of_that_session() {
    let w = world();
    std::fs::write(
        w.root.join("movies/Movie (2020).en.ass"),
        "[Script Info]\nScriptType: v4.00+\n\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi\n",
    )
    .unwrap();
    let alice = w.login("alice").await;
    let bob = w.login("bob").await;
    let (id_a, url_a) = plan(&w, &alice, w.movie).await;
    let (_, url_b) = plan(&w, &bob, w.movie).await;
    let sig_a = url_a.split_once("?sig=").unwrap().1;
    let sig_b = url_b.split_once("?sig=").unwrap().1;
    // The ASS file next to the video is stream 3: served as it is with the right signature.
    let r = fetch(&w, &format!("/play/{id_a}/subs/3.ass?sig={sig_a}")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(
        r.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/x-ssa")
    );
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    assert!(String::from_utf8(r.body).unwrap().contains("Dialogue:"));
    // No signature, a bent one, another session's one (bob's), none of them gets a byte.
    for what in ["subs/3.ass", "subs/3.sup", "fonts/1"] {
        for uri in [
            format!("/play/{id_a}/{what}"),
            format!("/play/{id_a}/{what}?sig={}", flip_last(sig_a)),
            format!("/play/{id_a}/{what}?sig={sig_b}"),
        ] {
            let r = fetch(&w, &uri).await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}");
            assert!(r.body.len() < 400, "{uri}");
        }
    }
    // With the right signature but a stream that is not that kind, or no such stream: no 2xx.
    for uri in [
        format!("/play/{id_a}/subs/3.sup?sig={sig_a}"),
        format!("/play/{id_a}/subs/0.ass?sig={sig_a}"),
        format!("/play/{id_a}/subs/99.ass?sig={sig_a}"),
        format!("/play/{id_a}/fonts/0?sig={sig_a}"),
        format!("/play/{id_a}/fonts/99?sig={sig_a}"),
        format!("/play/{id_a}/fonts/x?sig={sig_a}"),
        format!("/play/{id_a}/subs/3.exe?sig={sig_a}"),
    ] {
        assert!(fetch(&w, &uri).await.status.is_client_error(), "{uri}");
    }
}

/// A person may have 50 sessions open. The oldest had to go, also while its film was running.
#[tokio::test]
async fn opening_many_titles_never_ends_the_film_that_runs() {
    let w = world();
    let tv = w.login_on("alice", "tv").await;
    let phone = w.login_on("alice", "phone").await;
    let (film, url) = plan(&w, &tv, w.movie).await;
    let report = async |ms: i64| {
        let body = json!({"positionMs": ms, "paused": false});
        post(&w, &format!("/playback/{film}/progress"), &tv, body)
            .await
            .status
    };
    assert_eq!(report(1000).await, StatusCode::NO_CONTENT);
    let mut unseen = String::new();
    for i in 0..60 {
        w.clock.fetch_add(10_000, Ordering::SeqCst);
        let (_, u) = plan(&w, &phone, w.movie).await;
        if i == 0 {
            unseen = u;
        }
    }
    assert_eq!(fetch(&w, &url).await.status, StatusCode::OK);
    assert_eq!(report(601_000).await, StatusCode::NO_CONTENT);
    assert_eq!(
        fetch(&w, &unseen).await.status,
        StatusCode::UNAUTHORIZED,
        "there is still a limit"
    );
}

// (o)
#[tokio::test]
async fn range_request_gets_206() {
    let w = world();
    let t = w.login("alice").await;
    let (_, url) = plan(&w, &t, w.movie).await;
    let r = w.send(get(&url).header("range", "bytes=10-19")).await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, common::bytes_of(common::MOVIE_SIZE)[10..20]);
    assert_eq!(
        r.headers["content-range"].to_str().unwrap(),
        format!("bytes 10-19/{}", common::MOVIE_SIZE)
    );
    // The player holds a piece of this very file, or of the one that was here before.
    let etag = r.headers["etag"].to_str().unwrap().to_owned();
    for (held, want) in [
        (etag.as_str(), StatusCode::PARTIAL_CONTENT),
        ("\"another-file\"", StatusCode::OK),
    ] {
        let ask = get(&url).header("range", "bytes=10-19");
        let r = w.send(ask.header("if-range", held)).await;
        assert_eq!(r.status, want, "{held}");
    }
}

// (l)
#[tokio::test]
async fn expired_url_is_401() {
    let w = world();
    let t = w.login("alice").await;
    let (_, url) = plan(&w, &t, w.movie).await;
    assert_eq!(fetch(&w, &url).await.status, StatusCode::OK);
    // runtime 100 s + 6 h
    w.clock.fetch_add(7 * 3600 * 1000, Ordering::SeqCst);
    assert_eq!(fetch(&w, &url).await.status, StatusCode::UNAUTHORIZED);
}

// (m)
#[tokio::test]
async fn tampered_or_missing_signature_is_401() {
    let w = world();
    let t = w.login("alice").await;
    let (id, url) = plan(&w, &t, w.movie).await;
    let (path, sig) = url.split_once("?sig=").unwrap();
    for bad in [
        flip_last(sig),
        "short".into(),
        String::new(),
        "A".repeat(43),
    ] {
        let r = fetch(&w, &format!("{path}?sig={bad}")).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "sig {bad}");
    }
    assert_eq!(fetch(&w, path).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fetch(&w, &format!("/play/{id}/file?sig={sig}"))
            .await
            .status,
        StatusCode::OK
    );
}

// (n)
#[tokio::test]
async fn a_signature_of_another_session_or_file_is_refused() {
    let w = world();
    let t = w.login("alice").await;
    let (_, url_a) = plan(&w, &t, w.movie).await;
    let (id_b, url_b) = plan(&w, &t, w.ep1).await;
    let sig_a = url_a.split_once("?sig=").unwrap().1;
    let sig_b = url_b.split_once("?sig=").unwrap().1;
    // A's signature on B's session, and the reverse
    let r = fetch(&w, &format!("/play/{id_b}/file?sig={sig_a}")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let path_a = url_a.split_once("?sig=").unwrap().0;
    let r = fetch(&w, &format!("{path_a}?sig={sig_b}")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // an unknown session id, and a path-like one
    let r = fetch(
        &w,
        &format!("/play/{}/file?sig={sig_a}", Id::from_bytes([1; 16])),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = fetch(&w, &format!("/play/..%2Fsecret/file?sig={sig_a}")).await;
    assert!(
        matches!(
            r.status,
            StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "{}",
        r.status
    );
}

// (p)
#[tokio::test]
async fn capabilities_by_hash_and_unknown_hash_is_409() {
    let w = world();
    let t = w.login("alice").await;
    let a = post(&w, "/playback/capabilities", &t, caps()).await;
    assert_eq!(a.status, StatusCode::OK);
    let id = a.json()["capabilitiesId"].as_str().unwrap().to_owned();
    let again = post(&w, "/playback/capabilities", &t, caps()).await;
    assert_eq!(
        again.json()["capabilitiesId"],
        id,
        "same profile, same hash"
    );
    let mut other = caps();
    other["maxHeight"] = json!(720);
    let b = post(&w, "/playback/capabilities", &t, other).await;
    assert_ne!(b.json()["capabilitiesId"], id);

    let ok = post(
        &w,
        "/playback/plan",
        &t,
        json!({"itemId": w.movie.to_string(), "capabilitiesId": id}),
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(ok.json()["capabilitiesId"], id);
    assert!(ok.json()["method"].is_string());

    let unknown = post(
        &w,
        "/playback/plan",
        &t,
        json!({"itemId": w.movie.to_string(), "capabilitiesId": "0".repeat(32)}),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::CONFLICT);
    // neither profile nor hash
    let none = post(
        &w,
        "/playback/plan",
        &t,
        json!({"itemId": w.movie.to_string()}),
    )
    .await;
    assert!(none.status.is_client_error());
}

// (q)
#[tokio::test]
async fn a_hidden_item_is_404_for_prepare_and_plan() {
    let w = world();
    let bob = w.login("bob").await;
    let body = json!({"itemId": w.secret_movie.to_string(), "capabilities": caps()});
    assert_eq!(
        post(&w, "/playback/plan", &bob, body).await.status,
        StatusCode::NOT_FOUND
    );
    let r = post(
        &w,
        "/playback/prepare",
        &bob,
        json!({"itemId": w.secret_movie.to_string()}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // an id that does not exist looks the same
    let r = post(
        &w,
        "/playback/prepare",
        &bob,
        json!({"itemId": Id::from_bytes([5; 16]).to_string()}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // alice may
    let alice = w.login("alice").await;
    plan(&w, &alice, w.secret_movie).await;
}

/// The plan says which session is newer; the older one's late stop leaves the place alone.
#[tokio::test]
async fn a_late_stop_from_the_phone_keeps_the_tv_position() {
    let w = world();
    let film = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap();
    let file = film.files[0].id;
    let mut info = FileRepo::media_info(&w.repos, file)
        .unwrap()
        .unwrap_or_default();
    info.duration_ms = Some(20 * 60_000);
    FileRepo::set_probe(&w.repos, file, info).unwrap();
    let phone = w.login_on("alice", "phone").await;
    let tv = w.login_on("alice", "tv").await;
    let report = async |t: &str, id: &str, what: &str, ms: i64| {
        let uri = format!("/playback/{id}/{what}");
        let r = post(&w, &uri, t, json!({"positionMs": ms})).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    };
    let (p, _) = plan(&w, &phone, w.movie).await;
    report(&phone, &p, "progress", 250_000).await;
    w.clock.fetch_add(60_000, Ordering::SeqCst);
    let (t, _) = plan(&w, &tv, w.movie).await;
    report(&tv, &t, "progress", 600_000).await;
    report(&phone, &p, "stop", 250_000).await;
    let place = || {
        let d = UserItemDataRepo::get(&w.repos, w.alice, &film.content_key).unwrap();
        d.unwrap().position_ms
    };
    assert_eq!(place(), 600_000);
}

/// The starts and stops of films in the activity log, oldest first: what the webhooks and the
/// administrator's activity page are made from.
async fn plays(w: &World, root: &str) -> Vec<String> {
    let v = w.send(get("/admin/activity").token(root)).await.json();
    let mut out: Vec<String> = v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["type"].as_str())
        .filter(|t| t.starts_with("VideoPlayback"))
        .map(str::to_owned)
        .collect();
    out.reverse();
    out
}

#[tokio::test]
async fn a_film_says_once_that_it_started_and_once_that_it_stopped() {
    const START: &str = "VideoPlayback";
    const STOP: &str = "VideoPlaybackStopped";
    let w = world();
    let root = w.login("root").await;
    let t = w.login("alice").await;
    let report = async |id: &str, what: &str, ms: i64, paused: bool| {
        w.clock.fetch_add(10_000, Ordering::SeqCst);
        let body = match what {
            "stop" => json!({"positionMs": ms}),
            _ => json!({"positionMs": ms, "paused": paused}),
        };
        let r = post(&w, &format!("/playback/{id}/{what}"), &t, body).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    };
    let (a, _) = plan(&w, &t, w.movie).await;
    assert!(plays(&w, &root).await.is_empty(), "a plan plays nothing");
    report(&a, "progress", 0, true).await;
    assert!(plays(&w, &root).await.is_empty(), "loaded, still paused");
    report(&a, "progress", 1_000, false).await;
    assert_eq!(plays(&w, &root).await, [START]);
    report(&a, "progress", 11_000, false).await;
    report(&a, "progress", 11_000, true).await;
    report(&a, "progress", 12_000, false).await;
    assert_eq!(plays(&w, &root).await, [START], "a pause is no new start");
    // Another quality: the same film goes on in a new session.
    let (b, _) = plan(&w, &t, w.movie).await;
    report(&b, "progress", 22_000, false).await;
    assert_eq!(plays(&w, &root).await, [START]);
    report(&b, "stop", 32_000, false).await;
    assert_eq!(plays(&w, &root).await, [START, STOP]);
    // The page is loaded again and the stop of the old session arrives late: still one play.
    let (r1, _) = plan(&w, &t, w.movie).await;
    report(&r1, "progress", 32_000, false).await;
    let (r2, _) = plan(&w, &t, w.movie).await;
    report(&r2, "progress", 33_000, false).await;
    report(&r1, "stop", 33_000, false).await;
    assert_eq!(plays(&w, &root).await, [START, STOP, START]);
    report(&r2, "stop", 43_000, false).await;
    assert_eq!(plays(&w, &root).await, [START, STOP, START, STOP]);
}

#[tokio::test]
async fn two_devices_and_two_films_each_say_their_own_start() {
    let w = world();
    let root = w.login("root").await;
    let phone = w.login_on("alice", "phone").await;
    let tv = w.login_on("alice", "tv").await;
    let report = async |t: &str, id: &str, what: &str| {
        let r = post(
            &w,
            &format!("/playback/{id}/{what}"),
            t,
            json!({"positionMs": 1_000}),
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    };
    let (a, _) = plan(&w, &phone, w.movie).await;
    let (b, _) = plan(&w, &tv, w.movie).await;
    for _ in 0..3 {
        report(&phone, &a, "progress").await;
        report(&tv, &b, "progress").await;
    }
    assert_eq!(plays(&w, &root).await.len(), 2, "one start per device");
    report(&phone, &a, "stop").await;
    let v = plays(&w, &root).await;
    assert_eq!(v.len(), 3, "the other one plays on: {v:?}");
    // The next film right after the last one, within two seconds.
    let (c, _) = plan(&w, &phone, w.movie).await;
    report(&phone, &c, "progress").await;
    let starts = plays(&w, &root)
        .await
        .iter()
        .filter(|t| *t == "VideoPlayback")
        .count();
    assert_eq!(starts, 3);
}

#[tokio::test]
async fn a_film_seen_later_says_so_again() {
    const START: &str = "VideoPlayback";
    const STOP: &str = "VideoPlaybackStopped";
    let w = world();
    let root = w.login("root").await;
    let t = w.login("alice").await;
    let report = async |id: &str, what: &str, ms: i64| {
        w.clock.fetch_add(10_000, Ordering::SeqCst);
        let r = post(
            &w,
            &format!("/playback/{id}/{what}"),
            &t,
            json!({"positionMs": ms}),
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    };
    let (a, _) = plan(&w, &t, w.movie).await;
    report(&a, "progress", 1_000).await;
    report(&a, "stop", 32_000).await;
    let (c, _) = plan(&w, &t, w.movie).await;
    report(&c, "progress", 32_000).await;
    assert_eq!(plays(&w, &root).await, [START, STOP, START]);
}

#[tokio::test]
async fn progress_belongs_to_the_device_that_started_the_session() {
    let w = world();
    let a = w.login_on("alice", "dev-1").await;
    let other = w.login_on("alice", "dev-2").await;
    let (id, _) = plan(&w, &a, w.movie).await;
    let r = post(
        &w,
        &format!("/playback/{id}/progress"),
        &a,
        json!({"positionMs": 5000}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = post(
        &w,
        &format!("/playback/{id}/progress"),
        &other,
        json!({"positionMs": 5000}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

// (s)
#[tokio::test]
async fn search_never_returns_a_hidden_item() {
    let w = world();
    let alice = w.login("alice").await;
    let bob = w.login("bob").await;
    let r = w.send(get("/search?q=Secret").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["movies"].as_array().unwrap().len(), 1);
    let r = w.send(get("/search?q=Secret").token(&bob)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.json().to_string().contains(&w.secret_movie.to_string()));
    assert!(r.json()["movies"].as_array().unwrap().is_empty());
    // also by a part of the name and over every kind
    for q in ["Sec", "ecre", "secret"] {
        let r = w.send(get(&format!("/search?q={q}")).token(&bob)).await;
        assert!(
            !r.json().to_string().contains(&w.secret_movie.to_string()),
            "{q}"
        );
    }
    // what bob may see is found
    let r = w.send(get("/search?q=Movie").token(&bob)).await;
    assert_eq!(r.json()["movies"].as_array().unwrap().len(), 1);
    // no token, no search
    assert_eq!(
        w.send(get("/search?q=Movie")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

// (r) SEC-10
struct Scene {
    w: World,
    keep_token: String,
    token_b: String,
    ws_b: Ws,
    ws_a: Ws,
    url_b: String,
    url_a: String,
}

async fn scene() -> Scene {
    let w = world();
    let keep_token = w.login_on("alice", "dev-1").await;
    let token_b = w.login_on("alice", "dev-2").await;
    let addr = w.serve().await;
    let (_, url_a) = plan(&w, &keep_token, w.movie).await;
    let (_, url_b) = plan(&w, &token_b, w.movie).await;
    let mut socks = Vec::new();
    for t in [&token_b, &keep_token] {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
            .await
            .unwrap();
        ws.send(Message::Text(
            json!({"type": "hello", "token": t}).to_string().into(),
        ))
        .await
        .unwrap();
        loop {
            let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if matches!(&m, Message::Text(t) if t.contains("welcome")) {
                break;
            }
        }
        socks.push(ws);
    }
    let ws_a = socks.pop().unwrap();
    let ws_b = socks.pop().unwrap();
    assert_eq!(fetch(&w, &url_b).await.status, StatusCode::OK);
    Scene {
        w,
        keep_token,
        token_b,
        ws_b,
        ws_a,
        url_b,
        url_a,
    }
}

async fn closed_with(ws: &mut Ws) -> Option<u16> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(f))) => return f.map(|f| u16::from(f.code)),
                Some(Ok(_)) => {}
                _ => return None,
            }
        }
    })
    .await
    .expect("the socket was closed at once")
}

async fn assert_revoked(mut s: Scene) {
    assert_eq!(closed_with(&mut s.ws_b).await, Some(4003));
    assert_eq!(fetch(&s.w, &s.url_b).await.status, StatusCode::UNAUTHORIZED);
    // the other device is untouched
    assert_eq!(fetch(&s.w, &s.url_a).await.status, StatusCode::OK);
    let nothing = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if let Some(Ok(Message::Close(_))) | None = s.ws_a.next().await {
                return;
            }
        }
    })
    .await;
    assert!(nothing.is_err(), "the other device's socket must stay open");
    let _ = &s.keep_token;
}

#[tokio::test]
async fn sec10_password_change_closes_sockets_and_urls_of_other_devices() {
    let s = scene().await;
    let sess = s.w.session(&s.keep_token);
    s.w.core
        .change_password(
            &sess,
            s.w.alice,
            Some("secret-pass"),
            "another-secret-1",
            false,
        )
        .unwrap();
    // The device that changed it keeps working; every other one is out.
    assert!(s.w.core.authenticate(&s.keep_token, None).is_ok());
    assert!(s.w.core.authenticate(&s.token_b, None).is_err());
    assert_revoked(s).await;
}

#[tokio::test]
async fn sec10_logout_closes_that_devices_sockets_and_urls() {
    let s = scene().await;
    let sess = s.w.session(&s.token_b);
    s.w.core.logout(&sess).unwrap();
    assert_revoked(s).await;
}

#[tokio::test]
async fn sec10_device_delete_closes_that_devices_sockets_and_urls() {
    let s = scene().await;
    let root = s.w.login("root").await;
    let admin = s.w.session(&root);
    s.w.core.delete_device(&admin, "dev-2").unwrap();
    assert_revoked(s).await;
}

#[tokio::test]
async fn the_plan_lists_segments_and_always_has_chapters() {
    use engine_domain::{MediaSegment, SegmentKind, SegmentRepo, SegmentSource};
    let w = world();
    let t = w.login("alice").await;
    let body = json!({"itemId": w.movie.to_string(), "capabilities": caps()});
    let none = post(&w, "/playback/plan", &t, body.clone()).await.json();
    assert_eq!(none["segments"], json!([]));
    assert_eq!(none["chapters"], json!([]));
    assert!(none.get("trickplay").is_none());
    w.segments
        .replace(
            w.movie,
            SegmentSource::Manual,
            1,
            vec![
                MediaSegment {
                    id: Id::from_bytes([7; 16]),
                    item_id: w.movie,
                    kind: SegmentKind::Outro,
                    start_ms: 90_000,
                    end_ms: 100_000,
                    source: SegmentSource::Manual,
                    confidence: 100,
                },
                MediaSegment {
                    id: Id::from_bytes([8; 16]),
                    item_id: w.movie,
                    kind: SegmentKind::Intro,
                    start_ms: 5_000,
                    end_ms: 35_000,
                    source: SegmentSource::Manual,
                    confidence: 100,
                },
            ],
        )
        .unwrap();
    let v = post(&w, "/playback/plan", &t, body).await.json();
    assert_eq!(
        v["segments"],
        json!([
            {"kind": "intro", "startMs": 5000, "endMs": 35000},
            {"kind": "outro", "startMs": 90000, "endMs": 100000}
        ])
    );
}

/// The plan's chapters are what `ChapterBar::usable` allows: real ones sorted and deduped, nothing for one chapter or the
/// server's uniform placeholder grid.
#[tokio::test]
async fn the_plan_carries_only_usable_chapters() {
    let w = world();
    let t = w.login("alice").await;
    let body = json!({"itemId": w.movie.to_string(), "capabilities": caps()});
    let plan0 = post(&w, "/playback/plan", &t, body.clone()).await.json();
    let file: Id = plan0["fileId"].as_str().unwrap().parse().unwrap();
    let chapters = |marks: &[(i64, Option<&str>)]| {
        let marks: Vec<(i64, Option<String>)> = marks
            .iter()
            .map(|(ms, n)| (*ms, n.map(str::to_owned)))
            .collect();
        w.core.set_chapters(file, &marks).unwrap();
    };

    chapters(&[(0, Some("Anfang"))]);
    let one = post(&w, "/playback/plan", &t, body.clone()).await.json();
    assert_eq!(one["chapters"], json!([]));

    chapters(&[(0, None), (300_000, None), (600_000, None), (900_000, None)]);
    let grid = post(&w, "/playback/plan", &t, body.clone()).await.json();
    assert_eq!(grid["chapters"], json!([]));

    chapters(&[
        (540_000, Some("Der Hafen")),
        (0, Some("Anfang")),
        (540_000, Some("doppelt")),
        (1_260_000, None),
    ]);
    let real = post(&w, "/playback/plan", &t, body).await.json();
    assert_eq!(
        real["chapters"],
        json!([
            {"startMs": 0, "name": "Anfang"},
            {"startMs": 540_000, "name": "Der Hafen"},
            {"startMs": 1_260_000}
        ])
    );
}

/// A play address carries its own proof, so it could leave the house. It answers there only while the
/// person may use the server from outside: not without a password, not with remote access off.
#[tokio::test]
async fn a_play_address_follows_the_person_out_of_the_house_only_if_they_may() {
    use engine_domain::UserRepo;
    let w = world();
    let t = w.login("alice").await;
    let (_, url) = plan(&w, &t, w.movie).await;
    let at = |url: &str, ip: [u8; 4]| {
        let mut req = axum::http::Request::builder()
            .uri(url)
            .body(axum::body::Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(engine_api_swiftly::TestPeer(ip.into()));
        let app = w.app.clone();
        async move { tower::ServiceExt::oneshot(app, req).await.unwrap().status() }
    };
    let from = |ip| at(&url, ip);
    let (home, away) = ([192, 168, 1, 20], [8, 8, 8, 8]);
    // The same session, its id written in other ways the handlers read too.
    let (head, tail) = url.split_once("/play/").unwrap();
    let (id, rest) = tail.split_once('/').unwrap();
    let others = [
        format!("{}-{}", &id[..8], &id[8..]),
        id.to_uppercase(),
        format!("%{:02X}{}", id.as_bytes()[0], &id[1..]),
        format!("%7B{id}%7D"),
    ]
    .map(|id| format!("{head}/play/{id}/{rest}"));
    for u in &others {
        assert_eq!(at(u, away).await, StatusCode::OK, "{u}");
    }
    assert_eq!(from(away).await, StatusCode::OK);
    let hash = UserRepo::get(&w.repos, w.alice)
        .unwrap()
        .unwrap()
        .password_hash;
    UserRepo::set_password_hash(&w.repos, w.alice, None).unwrap();
    assert_eq!(from(away).await, StatusCode::FORBIDDEN, "no password");
    for u in &others {
        assert_eq!(at(u, away).await, StatusCode::FORBIDDEN, "{u}");
    }
    assert_eq!(from(home).await, StatusCode::OK);
    UserRepo::set_password_hash(&w.repos, w.alice, hash).unwrap();
    assert_eq!(from(away).await, StatusCode::OK);
    let mut p = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    p.enable_remote_access = false;
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
    assert_eq!(from(away).await, StatusCode::FORBIDDEN, "remote access off");
    assert_eq!(from(home).await, StatusCode::OK);
}

/// A player reports its place every few seconds; a heart set in that moment is never lost.
#[tokio::test]
async fn a_heart_set_while_the_place_is_reported_stays() {
    let w = world();
    let s = w.session(&w.login("alice").await);
    let key = ItemRepo::by_id(&w.repos, w.movie)
        .unwrap()
        .unwrap()
        .content_key;
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        t.spawn(|| {
            let mut at = 0;
            while !done.load(Ordering::SeqCst) {
                at += 1;
                let report = engine_core::ProgressReport {
                    kind: engine_core::ProgressKind::Progress,
                    item: w.movie,
                    position_ms: Some(20_000 + at % 1000),
                };
                w.core.report_progress(&s, report).unwrap();
            }
        });
        let mut lost = 0;
        for n in 0..1000 {
            let on = n % 2 == 0;
            w.core.set_favorite(&s, w.movie, on).unwrap();
            std::thread::yield_now();
            let d = UserItemDataRepo::get(&w.repos, w.alice, &key).unwrap();
            lost += usize::from(d.unwrap().is_favorite != on);
        }
        done.store(true, Ordering::SeqCst);
        assert_eq!(lost, 0, "a report wrote the old row back");
    });
}

/// Detail, list and sync go by the episodes, not by a mark of the series itself (one taken over from another server).
#[tokio::test]
async fn a_series_is_watched_when_its_episodes_are() {
    let w = world();
    let t = w.login("alice").await;
    let s = w.session(&t);
    let key = ItemRepo::by_id(&w.repos, w.series)
        .unwrap()
        .unwrap()
        .content_key;
    let id = w.series.to_string();
    let seen = async || {
        let one = w.send(get(&format!("/items/{id}")).token(&t)).await.json();
        let list = w
            .send(get("/items?kind=series&recursive=true").token(&t))
            .await
            .json();
        let rows = list["items"].as_array().unwrap().clone();
        let row = rows.into_iter().find(|i| i["id"] == *id).unwrap();
        (
            one["userData"]["played"].clone(),
            row["userData"]["played"].clone(),
        )
    };
    let mut own = UserItemData::new(w.alice, key.clone(), 1);
    own.played = true;
    UserItemDataRepo::set(&w.repos, own).unwrap();
    assert_eq!(seen().await, (json!(false), json!(false)));
    let marked = w
        .core
        .sync(&s, None, 1000)
        .unwrap()
        .changes
        .into_iter()
        .any(
            |c| matches!(c, SyncChange::UserData { item, data } if item == w.series && data.played),
        );
    assert!(!marked, "the sync feed says it is watched");

    w.core.set_played(&s, w.series, true, None).unwrap();
    assert_eq!(seen().await, (json!(true), json!(true)));
    w.core.set_played(&s, w.series, false, None).unwrap();
    let d = UserItemDataRepo::get(&w.repos, w.alice, &key).unwrap();
    assert!(!d.unwrap().played, "its own mark went too");
}

/// A long page counts every series, not only the first ones.
#[tokio::test]
async fn sixty_watched_series_on_one_page_all_say_so() {
    let w = world();
    let mut batch = Vec::new();
    for n in 0..60 {
        let at = batch.len();
        let key = format!("long:{n}");
        for (kind, tail, parent) in [
            (ItemKind::Series, "", None),
            (ItemKind::Season, ":S1", Some(ParentRef::InBatch(at))),
            (ItemKind::Episode, ":S1E1", Some(ParentRef::InBatch(at + 1))),
        ] {
            let title = format!("Long {n:02}{tail}");
            batch.push(ItemUpsert {
                provider_ids: vec![],
                ..item(
                    w.lib_shows,
                    kind,
                    &title,
                    &format!("{key}{tail}"),
                    parent,
                    None,
                    vec![],
                )
            });
        }
        let mut d = UserItemData::new(w.alice, format!("{key}:S1E1"), 1);
        d.played = true;
        UserItemDataRepo::set(&w.repos, d).unwrap();
    }
    ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let t = w.login("alice").await;
    let list = w
        .send(get("/items?kind=series&recursive=true&limit=100").token(&t))
        .await
        .json();
    let rows: Vec<&Value> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["title"].as_str().unwrap().starts_with("Long "))
        .collect();
    assert_eq!(rows.len(), 60);
    for r in rows {
        assert_eq!(r["userData"]["played"], true, "{}", r["title"]);
        assert_eq!(r["userData"]["unplayedCount"], 0, "{}", r["title"]);
    }
}

/// "Watched" on a series writes the row of every episode; a heart set in that moment is not lost.
#[tokio::test]
async fn a_heart_set_while_the_series_is_marked_watched_stays() {
    let w = world();
    let s = w.session(&w.login("alice").await);
    let key = ItemRepo::by_id(&w.repos, w.ep2)
        .unwrap()
        .unwrap()
        .content_key;
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        t.spawn(|| {
            let mut on = false;
            while !done.load(Ordering::SeqCst) {
                on = !on;
                w.core.set_played(&s, w.series, on, None).unwrap();
            }
        });
        let mut lost = 0;
        for n in 0..1000 {
            let on = n % 2 == 0;
            w.core.set_favorite(&s, w.ep2, on).unwrap();
            std::thread::yield_now();
            let d = UserItemDataRepo::get(&w.repos, w.alice, &key).unwrap();
            lost += usize::from(d.unwrap().is_favorite != on);
        }
        done.store(true, Ordering::SeqCst);
        assert_eq!(lost, 0, "marking as watched wrote the old row back");
    });
}

/// The browser draws an ASS file itself and reads UTF-8 only.
#[tokio::test]
async fn a_styled_subtitle_in_an_old_encoding_reaches_the_browser_as_utf8() {
    let w = world();
    // "Привет, как дела?" in Windows-1251.
    let mut ass = b"[Script Info]\n\n[Events]\nFormat: Layer, Start, End, Text\nDialogue: 0,0:00:01.00,0:00:02.00,".to_vec();
    ass.extend_from_slice(
        b"\xcf\xf0\xe8\xe2\xe5\xf2, \xea\xe0\xea \xe4\xe5\xeb\xe0? \xc2\xf1\xb8 \xf5\xee\xf0\xee\xf8\xee.\n",
    );
    std::fs::write(w.root.join("movies/Movie (2020).ru.ass"), ass).unwrap();
    let t = w.login("alice").await;
    let (id, url) = plan(&w, &t, w.movie).await;
    let sig = url.split_once("?sig=").unwrap().1;
    let r = fetch(&w, &format!("/play/{id}/subs/3.ass?sig={sig}")).await;
    assert_eq!(r.status, StatusCode::OK);
    let text = String::from_utf8(r.body).expect("UTF-8");
    assert!(text.contains("Привет, как дела? Всё хорошо."), "{text}");
}

/// The picture subtitles of a Blu-ray are large: they go out from the disk, piece by piece.
#[tokio::test]
async fn a_picture_subtitle_is_sent_as_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let w = common::world_with_cache(tmp.path().to_owned());
    let file = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap().files[0].id;
    let mut info = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    info.streams[2].codec = Some("hdmv_pgs_subtitle".into());
    let index = info.streams[2].idx;
    FileRepo::set_probe(&w.repos, file, info).unwrap();
    let real = std::fs::metadata(w.root.join("movies/Movie (2020).mkv")).unwrap();
    let mtime = real.modified().unwrap();
    let mtime = mtime.duration_since(std::time::UNIX_EPOCH).unwrap();
    let folder = engine_ffmpeg::subs::cache_folder(
        tmp.path(),
        &file.to_string(),
        real.len(),
        mtime.as_nanos(),
    );
    std::fs::create_dir_all(&folder).unwrap();
    let track: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(folder.join(format!("{index}.sup")), &track).unwrap();

    let t = w.login("alice").await;
    let (id, url) = plan(&w, &t, w.movie).await;
    let sig = url.split_once("?sig=").unwrap().1;
    let uri = format!("/play/{id}/subs/{index}.sup?sig={sig}");
    let r = fetch(&w, &uri).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(r.body == track);
    assert_eq!(r.headers["content-type"], "application/octet-stream");
    assert_eq!(r.headers["cache-control"], "no-store");
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    let r = w.send(get(&uri).header("range", "bytes=1000-1999")).await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert!(r.body == track[1000..2000]);
}
