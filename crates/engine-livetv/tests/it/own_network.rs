//! A list from outside names addresses of the own network: nothing connects to them, whichever way they come.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use engine_domain::Id;
use engine_livetv::feed::{Input, Upstream};
use engine_livetv::guard::{get_following, parse_source};
use engine_livetv::logo::LogoCache;
use engine_livetv::{Channel, Health, Tuner};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Counts its visitors and gives each the same answer.
async fn host(answer: String) -> (u16, Arc<AtomicUsize>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0; 4096];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    (port, seen)
}

fn ok(kind: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn tuner(source: &str) -> Tuner {
    Tuner {
        id: Id::from_bytes([2; 16]),
        name: "t".into(),
        source: source.into(),
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 60,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    }
}

fn channel(url: &str, logo: Option<&str>) -> Channel {
    Channel {
        id: Id::from_bytes([1; 16]),
        tuner: Id::from_bytes([2; 16]),
        key: "k".into(),
        number: None,
        name: "n".into(),
        logo: logo.map(str::to_owned),
        group: None,
        url: url.into(),
        guide_id: None,
        geo_de: false,
        health: Health::Unknown,
        health_at: None,
    }
}

/// The same machine under other names: a name that resolves to it, other addresses, other spellings.
fn ways(port: u16) -> Vec<String> {
    [
        "localhost",
        "127.0.0.2",
        "2130706434",
        "0x7f.2",
        "[::ffff:127.0.0.1]",
        "[::1]",
        "0.0.0.0",
    ]
    .map(|h| format!("http://{h}:{port}/x.png"))
    .to_vec()
}

#[tokio::test]
async fn a_stream_and_a_logo_do_not_reach_the_own_network() {
    let (port, seen) = host(ok("image/png", "\u{1}")).await;
    let public = "https://list.example/lineup.m3u";
    let dir = tempfile::tempdir().unwrap();
    let logos = LogoCache::new(dir.path());
    let wait = Duration::from_secs(5);
    for url in ways(port) {
        let source = parse_source(public).unwrap();
        assert!(
            get_following(&url, &source, false, wait, None)
                .await
                .is_err(),
            "{url}"
        );
        let (ch, from) = (channel(public, Some(&url)), tuner(public));
        assert!(logos.get(&ch, &from).await.is_err(), "{url}");
    }
    assert_eq!(seen.load(Ordering::SeqCst), 0);
}

/// The host of the list is allowed; where it sends on to is not.
#[tokio::test]
async fn a_redirect_and_a_playlist_do_not_lead_there_either() {
    let (inside, seen) = host(ok("video/mp2t", "secret")).await;
    for url in ways(inside) {
        let moved = format!(
            "HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let list = format!("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{url}\n#EXT-X-ENDLIST\n");
        for answer in [moved, ok("application/vnd.apple.mpegurl", &list)] {
            let (port, asked) = host(answer).await;
            let start = format!("http://127.0.0.1:{port}/live");
            let up = Upstream::new(&channel(&start, None), &tuner(&start));
            assert!(Input::open(up).await.is_err(), "{url}");
            assert!(asked.load(Ordering::SeqCst) > 0, "{url}");
        }
    }
    assert_eq!(seen.load(Ordering::SeqCst), 0);
}
