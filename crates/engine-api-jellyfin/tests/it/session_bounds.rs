//! What a sign-in of a narrower kind does not open: a PIN of an administrator and the cookie session of the Seerr
//! routes. And a request whose body never ends is answered in time.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_auth::ClientAuth;
use engine_domain::{Id, NewUser, Policy, UserRepo};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::common::{World, get, world};

fn boss(w: &World) -> Id {
    let new = NewUser {
        name: "admin".into(),
        password_hash: Some(engine_auth::hash_password("secret-pass").unwrap()),
        policy: Policy {
            is_administrator: true,
            ..Policy::default()
        },
        now: 1,
    };
    UserRepo::create(&w.repos, new).unwrap().id
}

fn sign_in(w: &World, password: &str, app: &str, device: &str) -> engine_core::LoginOk {
    w.core
        .login(engine_core::LoginRequest {
            username: "admin".into(),
            password: Some(password.to_owned().into()),
            client: ClientAuth {
                client: app.into(),
                device: "d".into(),
                device_id: device.into(),
                version: String::new(),
                token: None,
            },
            ip: "127.0.0.1".into(),
            local: true,
        })
        .unwrap()
}

/// An administrator may act as another person, somebody who only knows the PIN may not.
#[tokio::test]
async fn a_pin_session_does_not_act_as_somebody_else() {
    let w = world();
    let admin = boss(&w);
    let full = sign_in(&w, "secret-pass", "Web", "full");
    let owner = w.core.authenticate(full.token.expose(), None).unwrap();
    w.core
        .set_pin(&owner, admin, Some("4711"), Some("secret-pass"))
        .unwrap();
    let pin = sign_in(&w, "4711", "Web", "pin");
    assert!(pin.device.pin_login);
    let bob = w.bob;
    for uri in [
        format!("/Users/{bob}"),
        format!("/Users/{bob}/Items"),
        format!("/Items?userId={bob}"),
        format!("/UserViews?userId={bob}"),
        format!("/Users/{bob}/Items/Resume"),
        format!("/DisplayPreferences/usersettings?userId={bob}&client=emby"),
    ] {
        let r = w.send(get(&uri).token(full.token.expose())).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        let r = w.send(get(&uri).token(pin.token.expose())).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
    let r = w
        .send(
            get(&format!("/UserFavoriteItems/{}?userId={bob}", w.movie))
                .method(Method::POST)
                .token(pin.token.expose()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_seerr_session_opens_no_jellyfin_route() {
    let w = world();
    boss(&w);
    let s = sign_in(
        &w,
        "secret-pass",
        engine_core::SEERR_APP,
        &format!("{}x", engine_core::SEERR_DEVICE_PREFIX),
    );
    let t = s.token.expose();
    let cookie = format!("swiftly_session={t}");
    for uri in [
        "/Users/Me".to_owned(),
        "/Items".to_owned(),
        "/Auth/Keys".to_owned(),
        "/Sessions".to_owned(),
        format!("/Videos/{}/stream?static=true&api_key={t}", w.movie),
        format!("/Items/{}/Download?api_key={t}", w.movie),
        format!("/socket?api_key={t}"),
    ] {
        let r = w.send(get(&uri).token(t).header("cookie", &cookie)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

/// A body that trickles in holds its place no longer than the time limit of a request.
#[tokio::test]
async fn a_body_that_never_ends_is_given_up() {
    let w = world();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = engine_api_jellyfin::router_with_timeout(w.core.clone(), Duration::from_secs(1));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let body = json!({"Username": "alice", "Pw": "x"}).to_string();
    for path in [
        "/Users/AuthenticateByName".to_owned(),
        format!("/Items/{}/Images/Primary", w.movie),
        format!("/Videos/{}/stream", w.movie),
    ] {
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 5000\r\n\r\n{body}"
        );
        c.write_all(head.as_bytes()).await.unwrap();
        let (mut rd, mut wr) = c.into_split();
        let drip = tokio::spawn(async move {
            while wr.write_all(b" ").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        let start = Instant::now();
        let mut out = Vec::new();
        let ended = tokio::time::timeout(Duration::from_secs(8), rd.read_to_end(&mut out)).await;
        drip.abort();
        assert!(
            ended.is_ok(),
            "{path}: still open after {:?}",
            start.elapsed()
        );
        assert!(out.starts_with(b"HTTP/1.1 4"), "{path}");
    }
}
