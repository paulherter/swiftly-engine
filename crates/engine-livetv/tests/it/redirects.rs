//! What a stream request carries along when a provider redirects it: cookies only to the host that set them, a `Secure`
//! one never over http, and no login of the first address.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_livetv::guard::{get_following, parse_source};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Writes down every request; `/start` and `/again` redirect with `status`, everything else is the stream.
pub(super) async fn provider(status: u16) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            let answer = if head.starts_with("get /start") {
                format!(
                    "HTTP/1.1 {status} Moved\r\nLocation: /again\r\nSet-Cookie: plain=one; Path=/\r\nSet-Cookie: closed=two; Path=/; secure\r\n"
                )
            } else if head.starts_with("get /again") {
                format!("HTTP/1.1 {status} Moved\r\nLocation: http://localhost:{port}/stream\r\n")
            } else {
                "HTTP/1.1 200 OK\r\n".to_owned()
            };
            log.lock().unwrap().push(head);
            let _ = s
                .write_all(
                    format!("{answer}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
                )
                .await;
        }
    });
    (port, seen)
}

#[tokio::test]
async fn a_redirect_takes_no_cookie_and_no_login_to_another_host() {
    for status in [301, 302, 303, 307, 308] {
        let (port, seen) = provider(status).await;
        let start = format!("http://127.0.0.1:{port}/start?password=geheim");
        let tuner = parse_source(&start).unwrap();
        let wait = Duration::from_secs(5);
        let got = get_following(&start, &tuner, true, wait, None)
            .await
            .unwrap();
        assert_eq!(got.url.host_str(), Some("localhost"), "{status}");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3, "{status}");
        // The same host gets its cookie back, the one for https only stays away from http.
        assert!(seen[1].contains("cookie: plain=one\r\n"), "{}", seen[1]);
        for later in &seen[1..] {
            assert!(!later.contains("closed=two"), "{later}");
            assert!(!later.contains("geheim"), "{later}");
        }
        assert!(!seen[2].contains("cookie:"), "{}", seen[2]);
    }
}
