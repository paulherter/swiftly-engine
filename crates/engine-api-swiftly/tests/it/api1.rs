//! API-1 (R8 E2, E3, E4, E7 and decision S1): logout, /me, /auth/users, v1 Quick Connect, v1 images
//! with the token rule and the visibility check, and the frozen error table.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::net::IpAddr;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Resp, get, world, world_token_images};
use engine_api_swiftly::TestPeer;
use engine_domain::*;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

/// A request as seen from `ip` (LOCAL or REMOTE).
async fn from(w: &common::World, ip: &str, method: Method, uri: &str, body: Option<Value>) -> Resp {
    let mut b = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = b.body(body).unwrap();
    req.extensions_mut()
        .insert(TestPeer(ip.parse::<IpAddr>().unwrap()));
    let res = w.app.clone().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    Resp {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes().to_vec(),
    }
}

fn post(uri: &str) -> common::Req<'static> {
    get(uri).method(Method::POST)
}

#[tokio::test]
async fn e3_logout_invalidates_the_token_and_me_names_the_account() {
    let w = world();
    let t = w.login("alice").await;
    let me = w.send(get("/me").token(&t)).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json()["user"]["name"], "alice");
    assert_eq!(me.json()["deviceId"], "dev-1");
    assert_eq!(w.send(get("/me")).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        w.send(post("/auth/logout").token(&t)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get("/me").token(&t)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn e3_user_list_is_local_only() {
    let w = world();
    let local = from(&w, "192.168.1.20", Method::GET, "/auth/users", None).await;
    assert_eq!(local.status, StatusCode::OK);
    let names: Vec<_> = local
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"alice".to_owned()), "{names:?}");
    assert_eq!(local.json()[0]["hasPassword"], true);
    assert_eq!(local.json()[0]["hasAvatar"], false);
    let remote = from(&w, "8.8.8.8", Method::GET, "/auth/users", None).await;
    assert_eq!(remote.status, StatusCode::OK);
    assert_eq!(remote.json(), json!([]), "REMOTE sees no accounts");
}

/// Behind a proxy that says nothing about its clients the list is as empty as for anybody outside.
#[tokio::test]
async fn e3_user_list_is_empty_behind_a_quiet_proxy() {
    let count = async |w: &common::World, ip: &str, headers: &[(&str, &str)]| {
        let mut b = Request::builder().uri("/auth/users");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let mut req = b.body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(TestPeer(ip.parse::<IpAddr>().unwrap()));
        let res = w.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let list: Vec<Value> = serde_json::from_slice(&body).unwrap();
        list.len()
    };
    let host = ("host", "engine:8096");
    let w = common::world_in_container("veth", true);
    assert_eq!(count(&w, "172.18.0.2", &[host]).await, 0, "a container");
    assert!(count(&w, "172.18.0.1", &[host]).await > 0, "the gateway");
    assert!(count(&w, "192.168.1.20", &[host]).await > 0, "at home");
    let https = [host, ("sec-fetch-site", "same-origin")];
    assert_eq!(count(&w, "192.168.1.10", &https).await, 0, "HTTPS in front");
    let w = common::world_in_container("macvlan", true);
    assert!(count(&w, "172.18.0.2", &[host]).await > 0, "a device");
}

/// Where the server can not tell its network, a password works as at home, and what needs none is
/// refused with a sentence that is the same for every name.
#[tokio::test]
async fn e3_without_proof_of_home_only_a_password_signs_in() {
    let w = common::world_in_container("veth", false);
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "kid".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let list = from(&w, "192.168.1.20", Method::GET, "/auth/users", None).await;
    assert_eq!(list.json(), json!([]));
    let sign_in = async |ip: &str, name: &str, pw: &str| {
        let body = json!({"username": name, "password": pw, "deviceId": "tv"});
        from(&w, ip, Method::POST, "/auth/login", Some(body)).await
    };
    for name in ["kid", "alice", "nobody"] {
        let r = sign_in("192.168.1.20", name, "").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{name}");
        let text = r.json().to_string();
        assert!(text.contains("Melde dich mit deinem Passwort an"), "{text}");
    }
    let r = sign_in("192.168.1.20", "alice", "secret-pass").await;
    assert_eq!(r.status, StatusCode::OK);
    let r = sign_in("192.168.1.20", "alice", "wrong-pass").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "as everywhere");
    let r = sign_in("127.0.0.1", "kid", "").await;
    assert_eq!(r.status, StatusCode::OK, "at the server itself");
    // The session it got there is no way around.
    let token = r.json()["token"].as_str().unwrap().to_owned();
    for (ip, want) in [
        ("127.0.0.1", StatusCode::OK),
        ("192.168.1.20", StatusCode::FORBIDDEN),
    ] {
        let mut r = Request::builder()
            .uri("/me")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        r.extensions_mut()
            .insert(TestPeer(ip.parse::<IpAddr>().unwrap()));
        let res = w.app.clone().oneshot(r).await.unwrap();
        assert_eq!(res.status(), want, "{ip}");
    }
}

/// Initiate from the TV; returns (code, secret).
async fn initiate(w: &common::World, ip: &str) -> (String, String) {
    let r = from(
        w,
        ip,
        Method::POST,
        "/auth/quick-connect",
        Some(json!({"deviceId": "tv-1", "deviceName": "Living room", "client": "Swiftly TV"})),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let j = r.json();
    assert!(
        j["qr"]
            .as_str()
            .unwrap()
            .starts_with("swiftly://quickconnect?server="),
        "{j}"
    );
    assert!(
        j["qr"]
            .as_str()
            .unwrap()
            .ends_with(&format!("&code={}", j["code"].as_str().unwrap()))
    );
    (
        j["code"].as_str().unwrap().to_owned(),
        j["secret"].as_str().unwrap().to_owned(),
    )
}

fn poll_body(secret: &str) -> Value {
    json!({ "secret": secret })
}

#[tokio::test]
async fn e2_phone_approves_and_one_poll_returns_the_session() {
    let w = world();
    let (code, secret) = initiate(&w, "192.168.1.20").await;
    let phone = w.login("alice").await;
    // The phone sees who asks before it decides.
    let info = w
        .send(get(&format!("/auth/quick-connect/{code}")).token(&phone))
        .await;
    assert_eq!(info.status, StatusCode::OK);
    assert_eq!(info.json()["deviceName"], "Living room");
    assert_eq!(info.json()["approved"], false);
    // Needs a signed-in account.
    assert_eq!(
        w.send(post(&format!("/auth/quick-connect/{code}/approve")))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // The TV is already waiting in its long poll when the phone approves.
    let waiting = {
        let (app, s2) = (w.app.clone(), secret.clone());
        tokio::spawn(async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/auth/quick-connect/poll")
                .header("content-type", "application/json")
                .body(Body::from(poll_body(&s2).to_string()))
                .unwrap();
            let res = app.oneshot(req).await.unwrap();
            let st = res.status();
            (
                st,
                res.into_body().collect().await.unwrap().to_bytes().to_vec(),
            )
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        w.send(post(&format!("/auth/quick-connect/{code}/approve")).token(&phone))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let (st, body) = waiting.await.unwrap();
    assert_eq!(st, StatusCode::OK);
    let j: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(j["user"]["name"], "alice");
    let tv = j["token"].as_str().unwrap();
    assert_eq!(w.send(get("/me").token(tv)).await.status, StatusCode::OK);
    // The collection is single: a second poll finds nothing, a second approve fails.
    let again = w
        .send(post("/auth/quick-connect/poll").json(poll_body(&secret)))
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    let second = w
        .send(post(&format!("/auth/quick-connect/{code}/approve")).token(&phone))
        .await;
    assert_eq!(second.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn e2_second_approve_fails_and_a_secret_is_needed() {
    let w = world();
    let (code, secret) = initiate(&w, "192.168.1.20").await;
    let alice = w.login("alice").await;
    let bob = w.login_on("bob", "dev-b").await;
    let up = format!("/auth/quick-connect/{code}/approve");
    assert_eq!(
        w.send(post(&up).token(&alice)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(post(&up).token(&bob)).await.status,
        StatusCode::NOT_FOUND
    );
    // The code alone never gives a session; a wrong secret is 404.
    let wrong = w
        .send(post("/auth/quick-connect/poll").json(poll_body("nope")))
        .await;
    assert_eq!(wrong.status, StatusCode::NOT_FOUND);
    // An approved code is picked up at once, by the right secret, as alice.
    let ok = w
        .send(post("/auth/quick-connect/poll").json(poll_body(&secret)))
        .await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(ok.json()["user"]["name"], "alice");
}

#[tokio::test]
async fn e2_deny_ends_the_request_and_bad_codes_are_404() {
    let w = world();
    let (code, secret) = initiate(&w, "192.168.1.20").await;
    let t = w.login("alice").await;
    assert_eq!(
        w.send(post(&format!("/auth/quick-connect/{code}/deny")).token(&t))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(post("/auth/quick-connect/poll").json(poll_body(&secret)))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    for bad in ["12345", "abcdef", "1234567"] {
        assert_eq!(
            w.send(get(&format!("/auth/quick-connect/{bad}")).token(&t))
                .await
                .status,
            StatusCode::NOT_FOUND,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn e2_code_dies_after_five_minutes() {
    let w = world();
    let (code, secret) = initiate(&w, "192.168.1.20").await;
    let t = w.login("alice").await;
    w.clock.fetch_add(5 * 60_000 - 1_000, Ordering::SeqCst);
    assert_eq!(
        w.send(get(&format!("/auth/quick-connect/{code}")).token(&t))
            .await
            .status,
        StatusCode::OK
    );
    w.clock.fetch_add(1_000, Ordering::SeqCst);
    assert_eq!(
        w.send(get(&format!("/auth/quick-connect/{code}")).token(&t))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(post(&format!("/auth/quick-connect/{code}/approve")).token(&t))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(post("/auth/quick-connect/poll").json(poll_body(&secret)))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn e2_initiate_is_capped_at_ten_open_codes_per_address() {
    // A household may have 10 open codes behind one address (LAN or remote); the 11th is refused.
    // (Denying frees a slot, but approving and denying share the 10/min sign-in limiter, so the
    // codes simply stay open here.)
    let w = world();
    for ip in ["192.168.1.20", "8.8.8.8"] {
        for n in 0..10 {
            let r = from(&w, ip, Method::POST, "/auth/quick-connect", None).await;
            assert_eq!(r.status, StatusCode::OK, "{ip} #{n}");
        }
        let over = from(&w, ip, Method::POST, "/auth/quick-connect", None).await;
        assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS, "{ip}");
        assert!(over.headers.contains_key("retry-after"));
        assert_eq!(over.json()["code"], "rate_limited");
    }
}

/// Gives the movie and the private movie a stored picture (tag `t1`) and returns their ids.
fn with_pictures(w: &common::World) -> (Id, Id) {
    let private_root = LibraryRepo::get(&w.repos, w.lib_private).unwrap().roots[0].clone();
    let public = w.root.join("movies").join("poster.jpg");
    let secret = private_root.join("poster.jpg");
    std::fs::write(&secret, [0xff, 0xd8, 0xff, 0xd9]).unwrap();
    for (n, (item, path)) in [(w.movie, public), (w.secret_movie, secret)]
        .into_iter()
        .enumerate()
    {
        ImageRepo::set(
            &w.repos,
            ImageRow {
                id: Id::from_bytes([40 + n as u8; 16]),
                owner: ImageOwner::Item,
                owner_id: item,
                kind: "primary".into(),
                idx: 0,
                source: "local".into(),
                path: path.to_string_lossy().into_owned(),
                width: Some(2),
                height: Some(3),
                blurhash: None,
                dominant_rgb: None,
                tag: "t1".into(),
                fetched_at: 1,
            },
        )
        .unwrap();
    }
    (w.movie, w.secret_movie)
}

#[tokio::test]
async fn e4_image_has_etag_304_and_immutable_caching() {
    let w = world();
    let (movie, _) = with_pictures(&w);
    let t = w.login("alice").await;
    let uri = format!("/images/{movie}/primary?tag=t1");
    let r = w.send(get(&uri).token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert_eq!(r.headers["etag"], "\"t1\"");
    assert!(
        r.headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    let again = w
        .send(get(&uri).token(&t).header("if-none-match", "\"t1\""))
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    // Without a tag the URL may change content: no immutable.
    let plain = w
        .send(get(&format!("/images/{movie}/primary")).token(&t))
        .await;
    assert!(
        !plain.headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    // A kind outside the list is a 400 in the v1 error form.
    let bad = w
        .send(get(&format!("/images/{movie}/nope")).token(&t))
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn s1_restricted_account_gets_404_for_an_item_outside_its_libraries() {
    let w = world();
    let (movie, secret) = with_pictures(&w);
    let bob = w.login_on("bob", "dev-b").await;
    let alice = w.login("alice").await;
    assert_eq!(
        w.send(get(&format!("/images/{movie}/primary")).token(&bob))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        w.send(get(&format!("/images/{secret}/primary")).token(&bob))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(get(&format!("/images/{secret}/primary")).token(&alice))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn s1_switch_on_lets_tokenless_requests_through_off_needs_a_token() {
    let on = world();
    let (movie, _) = with_pictures(&on);
    assert_eq!(
        on.send(get(&format!("/images/{movie}/primary")))
            .await
            .status,
        StatusCode::OK
    );
    // A wrong token is refused in both modes.
    assert_eq!(
        on.send(get(&format!("/images/{movie}/primary")).token("nope"))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let off = world_token_images();
    let (movie, _) = with_pictures(&off);
    assert_eq!(
        off.send(get(&format!("/images/{movie}/primary")))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let t = off.login("alice").await;
    assert_eq!(
        off.send(get(&format!("/images/{movie}/primary")).token(&t))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn e7_error_table_equals_describe() {
    use engine_api_swiftly::error::{Rejected, describe};
    use std::time::Duration;
    let secs = Duration::from_secs(1);
    let all = [
        EngineError::NotFound,
        EngineError::Forbidden,
        EngineError::Unauthenticated,
        EngineError::invalid("f", "m"),
        EngineError::Busy { retry_after: secs },
        EngineError::Overloaded { retry_after: secs },
        EngineError::Offline { path: "/x".into() },
        EngineError::External {
            provider: "p".into(),
        },
        EngineError::External {
            provider: engine_livetv::hdhomerun::BUSY_PROVIDER.into(),
        },
        EngineError::DiskFull,
        EngineError::CursorExpired,
        EngineError::CapabilitiesUnknown,
        EngineError::Io("x".into()),
        EngineError::Db("x".into()),
        EngineError::Refused {
            code: "request_quota_exceeded",
            message: "m".into(),
            retry_after: Some(secs),
        },
        EngineError::Refused {
            code: "request_blocked",
            message: "m".into(),
            retry_after: None,
        },
        EngineError::Refused {
            code: "import_too_large",
            message: "m".into(),
            retry_after: None,
        },
        EngineError::Refused {
            code: engine_core::LIVE_FORMAT_CODE,
            message: "m".into(),
            retry_after: None,
        },
        EngineError::Conflict {
            code: "metadata_off",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "music_folder_read_only",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "server_id_locked",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_invalid",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_too_new",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_unreachable",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_expired",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_incomplete",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_no_list",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_changed",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_other_source",
            message: "m".into(),
        },
        EngineError::Conflict {
            code: "plugin_no_address",
            message: "m".into(),
        },
        engine_domain::missing::missing_changed(),
        engine_domain::missing::scan_running(),
    ];
    let mut code_rows: Vec<(String, u16)> = all
        .iter()
        .map(|e| {
            let (s, c, _) = describe(e);
            (c.to_owned(), s.as_u16())
        })
        .collect();
    for s in [
        StatusCode::PAYLOAD_TOO_LARGE,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
    ] {
        let r = Rejected::from_status(s);
        code_rows.push((r.1.to_owned(), r.0.as_u16()));
    }
    // The invite page answers its 410 by itself (not through `describe`).
    code_rows.push(("invite_gone".to_owned(), 410));
    // The music switch of the server answers by itself too (`music_switch`).
    code_rows.push((engine_api_swiftly::MUSIC_NOT_SET_UP.to_owned(), 404));
    // The limit for one request answers by itself (`mw::base`).
    code_rows.push(("timed_out".to_owned(), 408));
    code_rows.sort();
    code_rows.dedup();
    let spec = include_str!("../../../../docs/api-v1-errors.md");
    let mut doc_rows: Vec<(String, u16)> = spec
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| code") && !l.starts_with("|---"))
        .map(|l| {
            let c: Vec<_> = l.split('|').map(str::trim).collect();
            (c[1].to_owned(), c[2].parse().unwrap())
        })
        .collect();
    doc_rows.sort();
    assert_eq!(
        doc_rows, code_rows,
        "docs/api-v1-errors.md and describe() differ"
    );
}

/// Every code of `docs/api-v1-errors.md` has one German sentence for people, the doc shows the same
/// sentence, and what the API sends for the generic errors is that sentence (never an English
/// developer note). A new code without a sentence fails here.
#[tokio::test]
async fn every_error_code_has_a_sentence_for_people() {
    use engine_api_swiftly::error::{
        Rejected, SENTENCES, describe, external_sentence, reason_sentence, sentence,
    };
    use swiftly_proto::v1::play::Reason;
    let spec = include_str!("../../../../docs/api-v1-errors.md");
    let mut listed = 0;
    for l in spec
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| code") && !l.starts_with("|---"))
    {
        let c: Vec<_> = l.split('|').map(str::trim).collect();
        let (code, doc) = (c[1], c[4]);
        let s = sentence(code).unwrap_or_else(|| panic!("{code} has no sentence in SENTENCES"));
        assert_eq!(doc, s, "{code}: docs and SENTENCES differ");
        listed += 1;
    }
    assert_eq!(
        listed,
        SENTENCES.len(),
        "SENTENCES holds a code the doc does not list"
    );
    let plain = |what: &str, s: &str| {
        assert!(
            s.starts_with(char::is_uppercase),
            "{what}: not a sentence for people: {s}"
        );
        assert!(
            s.chars().count() >= 10 && s.chars().count() <= 160,
            "{what}: length: {s}"
        );
        assert!(!s.contains("  "), "{what}: {s}");
    };
    for (code, s) in SENTENCES {
        plain(code, s);
    }
    // The generic answers carry the sentence of their code, not a developer note.
    let secs = std::time::Duration::from_secs(1);
    for e in [
        EngineError::NotFound,
        EngineError::Forbidden,
        EngineError::Unauthenticated,
        EngineError::Busy { retry_after: secs },
        EngineError::Overloaded { retry_after: secs },
        EngineError::Offline { path: "/x".into() },
        EngineError::External {
            provider: "p".into(),
        },
        EngineError::DiskFull,
        EngineError::CursorExpired,
        EngineError::CapabilitiesUnknown,
        EngineError::Io("x".into()),
    ] {
        let (_, code, msg) = describe(&e);
        plain(code, &msg);
        if code != "external_failed" {
            assert_eq!(Some(msg.as_str()), sentence(code), "{code}");
        }
    }
    for s in [
        StatusCode::PAYLOAD_TOO_LARGE,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        StatusCode::BAD_REQUEST,
    ] {
        let r = Rejected::from_status(s);
        assert_eq!(sentence(r.1), Some(r.2.as_str()));
    }
    for p in [
        "seerr",
        "tmdb",
        "musicbrainz",
        "radarr",
        "sonarr",
        "lidarr",
        "slskd",
        "anything",
    ] {
        plain(p, &external_sentence(p));
    }
    for r in [
        Reason::ContainerUnsupported,
        Reason::VideoCodecUnsupported,
        Reason::AudioCodecUnsupported,
        Reason::ResolutionTooHigh,
        Reason::BitrateTooHigh,
        Reason::HdrUnsupported,
        Reason::NoTranscoder,
        Reason::TranscodingOff,
        Reason::TranscodingNotAllowed,
        Reason::AudioTrackSelected,
        Reason::SubtitleExtraction,
        Reason::SubtitleBurnIn,
        Reason::NotProbed,
        Reason::BitrateUnknown,
        Reason::DolbyVisionUnconvertible,
        Reason::Unknown,
    ] {
        plain(&format!("{r:?}"), reason_sentence(r));
    }
}

/// `isAdmin` says what this sign-in may do, not what role the account has: a PIN sign-in of an
/// administrator is refused on every admin route (SEC-15), so the web must not show them.
#[tokio::test]
async fn a_pin_sign_in_of_an_administrator_is_not_called_an_administrator() {
    let w = world();
    let pw = w.login("root").await;
    assert_eq!(
        w.send(get("/me").token(&pw)).await.json()["user"]["isAdmin"],
        true
    );
    let set = post("/me/pin")
        .token(&pw)
        .json(json!({"pin": "4711", "current": "secret-pass"}));
    assert_eq!(w.send(set).await.status, StatusCode::NO_CONTENT);
    let login = |password: &str| {
        Some(json!({"username": "root", "password": password, "deviceId": "sofa"}))
    };
    let r = from(
        &w,
        "192.168.1.5",
        Method::POST,
        "/auth/login",
        login("4711"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["user"]["isAdmin"], false);
    let pin = r.json()["token"].as_str().unwrap().to_owned();
    assert_eq!(
        w.send(get("/me").token(&pin)).await.json()["user"]["isAdmin"],
        false
    );
    assert_eq!(
        w.send(get("/admin/overview").token(&pin)).await.status,
        StatusCode::FORBIDDEN
    );
    let device = w.session(&pw).device.id;
    for uri in [
        format!("/admin/users/{}/devices/{device}", w.root_user),
        "/admin/metadata/tmdb".to_owned(),
        format!("/me/sign-ins/{device}"),
    ] {
        let r = w.send(get(&uri).method(Method::DELETE).token(&pin)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
    assert_eq!(
        w.send(get("/me").token(&pw)).await.status,
        StatusCode::OK,
        "the other sign-in is still there"
    );
    // The password on the same device is an administrator again.
    let r = from(
        &w,
        "192.168.1.5",
        Method::POST,
        "/auth/login",
        login("secret-pass"),
    )
    .await;
    assert_eq!(r.json()["user"]["isAdmin"], true);
}
