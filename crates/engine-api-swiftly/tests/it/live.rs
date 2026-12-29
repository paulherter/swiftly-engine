//! The v1 socket: the first message must be a valid hello, else it closes with 4001; a foreign
//! Origin closes with 4003 (ARCHITECTURE.md 2.7a).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use engine_api_swiftly::{HealthBoard, LiveConfig, NoScan, ServerInfo, V1State};
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::Id;
use engine_testkit::FakeRepos;
use futures_util::StreamExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn serve() -> std::net::SocketAddr {
    let core = Core::new(
        Repos::from_one(FakeRepos::new()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "Test".into(),
            quick_connect_enabled: false,
        },
    );
    let app = engine_api_swiftly::router_with_live(
        V1State {
            core,
            health: HealthBoard::default(),
            scan: Arc::new(NoScan),
            info: Arc::new(ServerInfo {
                version: "0".into(),
                started_at: 0,
            }),
            setup_token: None,
            setup_token_file: None,
        },
        Duration::from_secs(30),
        LiveConfig {
            hello_timeout: Duration::from_millis(300),
            ..LiveConfig::default()
        },
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

async fn close_code(addr: std::net::SocketAddr, origin: Option<&str>, first: Option<&str>) -> u16 {
    let mut req = format!("ws://{addr}/events").into_client_request().unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    if let Some(t) = first {
        use futures_util::SinkExt;
        ws.send(Message::Text(t.into())).await.unwrap();
    }
    while let Some(Ok(m)) = ws.next().await {
        if let Message::Close(Some(f)) = m {
            return f.code.into();
        }
    }
    panic!("closed without a close frame");
}

#[tokio::test]
async fn no_hello_in_time_closes_4001() {
    assert_eq!(close_code(serve().await, None, None).await, 4001);
}

#[tokio::test]
async fn garbage_first_message_closes_4001() {
    assert_eq!(close_code(serve().await, None, Some("hi")).await, 4001);
}

#[tokio::test]
async fn unknown_token_closes_4001() {
    let hello = r#"{"type":"hello","token":"nope"}"#;
    assert_eq!(close_code(serve().await, None, Some(hello)).await, 4001);
}

#[tokio::test]
async fn foreign_origin_closes_4003() {
    let hello = r#"{"type":"hello","token":"nope"}"#;
    let c = close_code(serve().await, Some("https://evil.example"), Some(hello)).await;
    assert_eq!(c, 4003);
}
