//! LIVE-7: finding an HDHomeRun by UDP and reading it over HTTP, against fakes on 127.0.0.1.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use engine_livetv::hdhomerun::{self, DISCOVER_PACKET};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

/// A fake device that answers the discovery request with one junk datagram and one reply.
async fn fake_udp() -> std::net::SocketAddr {
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = s.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 64];
        let (n, from) = s.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            &buf[..n],
            &DISCOVER_PACKET,
            "the request is the protocol's discover packet"
        );
        // Too short, and the wrong type: both ignored.
        s.send_to(&[0, 3, 0, 0], from).await.unwrap();
        s.send_to(&[0u8; 20], from).await.unwrap();
        let mut reply = vec![0, 3, 0, 12, 1, 4, 0, 0, 0, 1, 2, 4, 18, 52, 171, 205];
        reply.extend_from_slice(&[0, 0, 0, 0]);
        s.send_to(&reply, from).await.unwrap();
    });
    addr
}

async fn fake_http(discover: &'static str, lineup: &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let (st, body) = match head.split_whitespace().nth(1) {
                    Some("/discover.json") => ("200 OK", discover),
                    Some("/lineup.json") => ("200 OK", lineup),
                    _ => ("404 Not Found", "no"),
                };
                let h = format!(
                    "HTTP/1.1 {st}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(h.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    port
}

#[tokio::test]
async fn udp_discovery_collects_valid_replies_only() {
    let target = fake_udp().await;
    let ips = hdhomerun::discover_addresses(target, Duration::from_millis(500))
        .await
        .unwrap();
    assert_eq!(ips, vec![std::net::IpAddr::from([127, 0, 0, 1])]);
}

#[tokio::test]
async fn nobody_answering_is_an_empty_list() {
    // A port nobody listens on: the datagram is lost or refused, the search ends empty.
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = s.local_addr().unwrap();
    let ips = hdhomerun::discover_addresses(target, Duration::from_millis(200))
        .await
        .unwrap();
    assert!(ips.is_empty());
}

#[tokio::test]
async fn a_device_is_read_over_http() {
    let port = fake_http(
        r#"{"FriendlyName":"Fake","DeviceID":"ABCD","TunerCount":3}"#,
        r#"[{"GuideNumber":"4.1","GuideName":"Vier","HD":1},{"GuideNumber":"5","GuideName":"Secret","DRM":1}]"#,
    )
    .await;
    let base = hdhomerun::parse_address(&format!("127.0.0.1:{port}")).unwrap();
    let d = hdhomerun::device_info(&base).await.unwrap();
    assert_eq!((d.tuner_count, d.friendly_name.as_str()), (3, "Fake"));
    let e = hdhomerun::fetch_entries(&base).await.unwrap();
    assert_eq!(e.len(), 1);
    // No URL from the device: built on port 5004.
    assert_eq!(e[0].url, "http://127.0.0.1:5004/auto/v4.1");
    assert_eq!(e[0].number.as_deref(), Some("4.1"));
    // A server that is no tuner is said so.
    let other = fake_http("<html>", "<html>").await;
    let b = hdhomerun::parse_address(&format!("127.0.0.1:{other}")).unwrap();
    assert!(hdhomerun::device_info(&b).await.is_err());
    assert!(hdhomerun::fetch_entries(&b).await.is_err());
}
