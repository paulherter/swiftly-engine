//! Remote control of another session: the routes, the rights, and a real two-client run over
//! WebSocket against a served app.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{self, get};

use std::time::Duration;

use axum::http::{Method, StatusCode};
use engine_domain::{NewUser, Policy, UserRepo};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve(w: &common::World) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

async fn connect(addr: std::net::SocketAddr, token: &str) -> Ws {
    let url = format!("ws://{addr}/socket?api_key={token}");
    let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws
}

/// Reads until a message passes `pick`; other messages (keep-alives, state) are skipped.
async fn until(ws: &mut Ws, pick: impl Fn(&Value) -> bool) -> Value {
    let mut seen = Vec::new();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap_or_else(|_| panic!("no matching message in time; saw {seen:?}"))
            .expect("open")
            .expect("ok");
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if pick(&v) {
                return v;
            }
            seen.push(
                v["MessageType"].as_str().unwrap_or("").to_owned() + &v["Data"]["Type"].to_string(),
            );
        }
    }
}

async fn post(w: &common::World, t: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let r = w
        .send(get(path).method(Method::POST).token(t).json(body))
        .await;
    let j = if r.body.is_empty() {
        Value::Null
    } else {
        r.json()
    };
    (r.status, j)
}

fn add_admin(w: &common::World) {
    let pw = engine_auth::hash_password("secret-pass").unwrap();
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "root".into(),
            password_hash: Some(pw),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
}

async fn session_id(w: &common::World, admin_token: &str, user: &str) -> String {
    let r = w.send(get("/Sessions").token(admin_token)).await;
    r.json()
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["UserName"] == user)
        .unwrap_or_else(|| panic!("a session of {user}"))["Id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn remote_control_reaches_the_device_and_follows_the_rights() {
    let w = common::world();
    add_admin(&w);
    let (a, b) = (w.login("alice").await, w.login("bob").await);
    let r = w.login("root").await;
    let addr = serve(&w).await;
    let (mut wa, mut wb) = (connect(addr, &a).await, connect(addr, &b).await);
    let (sa, sb) = (
        session_id(&w, &r, "alice").await,
        session_id(&w, &r, "bob").await,
    );

    // The administrator controls Bob's device; Bob's socket gets the Jellyfin messages.
    let (st, _) = post(
        &w,
        &r,
        &format!("/Sessions/{sb}/Playing/Pause"),
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let m = until(&mut wb, |v| v["MessageType"] == "Playstate").await;
    assert_eq!(m["Data"]["Command"], "Pause");
    let (st, _) = post(
        &w,
        &r,
        &format!("/Sessions/{sb}/Message"),
        json!({"Text": "hi", "TimeoutMs": 500}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let m = until(&mut wb, |v| v["MessageType"] == "GeneralCommand").await;
    assert_eq!(m["Data"]["Name"], "DisplayMessage");
    assert_eq!(m["Data"]["Arguments"]["Header"], "Message from Server");
    assert_eq!(m["Data"]["Arguments"]["Text"], "hi");
    let url = format!(
        "/Sessions/{sb}/Playing?playCommand=PlayNow&itemIds={}&startPositionTicks=5",
        w.movie
    );
    assert_eq!(
        post(&w, &r, &url, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
    let m = until(&mut wb, |v| v["MessageType"] == "Play").await;
    assert_eq!(m["Data"]["ItemIds"][0], w.movie.to_string());
    assert_eq!(m["Data"]["StartPositionTicks"], 5);
    let (st, _) = post(
        &w,
        &r,
        &format!("/Sessions/{sb}/Command/GoHome"),
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until(&mut wb, |v| v["Data"]["Name"] == "GoHome").await;
    let (st, _) = post(
        &w,
        &r,
        &format!("/Sessions/{sb}/Command"),
        json!({"Name": "SetVolume", "Arguments": {"Volume": "30"}}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until(&mut wb, |v| v["Data"]["Arguments"]["Volume"] == "30").await;
    let (st, _) = post(
        &w,
        &r,
        &format!(
            "/Sessions/{sb}/Viewing?itemType=Movie&itemId={}&itemName=M",
            w.movie
        ),
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until(&mut wb, |v| v["Data"]["Name"] == "DisplayContent").await;

    // Items the target may not play, and unknown commands, are refused.
    let url = format!(
        "/Sessions/{sb}/Playing?playCommand=PlayNow&itemIds={}",
        w.secret_movie
    );
    assert_eq!(
        post(&w, &r, &url, Value::Null).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(
            &w,
            &r,
            &format!("/Sessions/{sb}/Playing/Explode"),
            Value::Null
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );

    // A person controls only their own devices (others look absent); an unknown id is 404.
    assert_eq!(
        post(
            &w,
            &b,
            &format!("/Sessions/{sa}/Playing/Pause"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (st, _) = post(
        &w,
        &b,
        &format!("/Sessions/{sb}/Playing/Unpause"),
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until(&mut wb, |v| v["Data"]["Command"] == "Unpause").await;
    assert_eq!(
        post(
            &w,
            &r,
            "/Sessions/00000000000000000000000000000001/Playing/Pause",
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    // Nothing leaked to Alice's socket.
    assert!(
        tokio::time::timeout(
            Duration::from_millis(300),
            until(&mut wa, |v| v["MessageType"] == "Playstate")
        )
        .await
        .is_err()
    );
}
