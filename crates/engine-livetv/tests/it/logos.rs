//! LIVE-2: channel logos from the playlist (`tvg-logo`) and the guide (`<icon src>`); every address
//! goes through the shared fetch guard. No network: refused addresses never reach a socket.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::Id;
use engine_livetv::logo::{LogoCache, fill_from_guide, has_logo, tag_for};
use engine_livetv::m3u::parse_m3u;
use engine_livetv::xmltv::{XmlChannel, parse_xmltv};
use engine_livetv::{Channel, Tuner};

fn channel(guide_id: Option<&str>, logo: Option<&str>) -> Channel {
    Channel {
        id: Id::from_bytes([1; 16]),
        tuner: Id::from_bytes([2; 16]),
        key: "k".into(),
        number: None,
        name: "Eins".into(),
        logo: logo.map(str::to_owned),
        group: None,
        url: "http://tuner.example/s".into(),
        guide_id: guide_id.map(str::to_owned),
        geo_de: false,
        health: engine_livetv::Health::Unknown,
        health_at: None,
    }
}

fn guide_ch(id: &str, icon: Option<&str>) -> XmlChannel {
    XmlChannel {
        id: id.into(),
        names: vec!["Eins".into()],
        icon: icon.map(str::to_owned),
    }
}

#[test]
fn playlist_and_guide_logo_addresses_are_read() {
    let m =
        parse_m3u("#EXTM3U\n#EXTINF:-1 tvg-id=\"a\" tvg-logo=\"http://l/a.png\",A\nhttp://h/s\n");
    assert_eq!(m[0].logo.as_deref(), Some("http://l/a.png"));
    let g = parse_xmltv(
        b"<tv><channel id=\"a\"><display-name>A</display-name><icon src=\"http://l/g.png\"/></channel></tv>",
    )
    .unwrap();
    assert_eq!(g.channels[0].icon.as_deref(), Some("http://l/g.png"));
}

#[test]
fn guide_icon_fills_only_a_missing_playlist_logo() {
    let guide = [
        guide_ch("a", Some("http://l/g.png")),
        guide_ch("b", None),
        guide_ch("c", Some("  ")),
    ];
    let mut v = vec![
        channel(Some("a"), None),
        channel(Some("a"), Some("http://l/own.png")),
        channel(Some("b"), None),
        channel(Some("c"), None),
        channel(None, None),
        channel(Some("zzz"), Some("")),
    ];
    fill_from_guide(&mut v, &guide);
    assert_eq!(v[0].logo.as_deref(), Some("http://l/g.png"));
    assert_eq!(v[1].logo.as_deref(), Some("http://l/own.png"));
    assert_eq!(v[2].logo, None);
    assert_eq!(v[3].logo, None);
    assert_eq!(v[4].logo, None);
    assert_eq!(v[5].logo.as_deref(), Some(""));
}

#[test]
fn addresses_the_fetch_guard_refuses_are_no_logo() {
    for bad in [
        "file:///etc/passwd",
        "http://169.254.169.254/latest",
        "http://user:pw@host/x.png",
        "ftp://h/x.png",
        "data:image/png;base64,AAAA",
    ] {
        assert!(!has_logo(&channel(None, Some(bad))), "{bad}");
    }
    assert!(has_logo(&channel(
        None,
        Some("https://logos.example.org/a.png")
    )));
    assert!(!has_logo(&channel(None, None)));
}

#[tokio::test]
async fn the_cache_refuses_a_forbidden_address_before_any_connection() {
    let dir = tempfile::tempdir().unwrap();
    let cache = LogoCache::new(dir.path());
    let tuner = Tuner {
        id: Id::from_bytes([2; 16]),
        name: "t".into(),
        source: "https://tuner.example/lineup.m3u".into(),
        allow_private: true,
        allow_overlay: false,
        refresh_minutes: 60,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    };
    for bad in ["http://169.254.169.254/x.png", "file:///etc/passwd"] {
        assert!(cache.get(&channel(None, Some(bad)), &tuner).await.is_err());
    }
    assert!(cache.get(&channel(None, None), &tuner).await.is_err());
    assert!(
        cache
            .cached(&tag_for("http://169.254.169.254/x.png"))
            .is_none()
    );
}

#[test]
fn a_cached_file_is_found_by_the_tag_of_its_address() {
    let dir = tempfile::tempdir().unwrap();
    let tag = tag_for("https://l/a.png");
    std::fs::write(dir.path().join(format!("{tag}.png")), b"x").unwrap();
    let c = LogoCache::new(dir.path()).cached(&tag).unwrap();
    assert_eq!(c.content_type, "image/png");
}

/// Wikimedia answers 403 to a fetch without a User-Agent, which left every ARD logo of the preset empty.
#[tokio::test]
async fn every_fetch_names_itself() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = s.read(&mut buf).await.unwrap();
        s.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
    });
    let c = engine_livetv::guard::client(true, Some(std::time::Duration::from_secs(5))).unwrap();
    c.get(format!("http://127.0.0.1:{port}/logo.png"))
        .send()
        .await
        .unwrap();
    let req = seen.await.unwrap();
    assert!(req.contains("\r\nuser-agent: swiftly-engine/"), "{req}");
}

/// A guide page asks for every logo at once; Wikimedia answered 429 to the later ones of that burst.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logos_are_fetched_a_few_at_a_time() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (n2, m2) = (Arc::clone(&now), Arc::clone(&most));
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let (n, m) = (Arc::clone(&n2), Arc::clone(&m2));
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await;
                m.fetch_max(n.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                n.fetch_sub(1, Ordering::SeqCst);
                let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
                let head = "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 8\r\nConnection: close\r\n\r\n";
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&png).await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let cache = LogoCache::new(dir.path());
    let tuner = Tuner {
        id: Id::from_bytes([2; 16]),
        name: "t".into(),
        source: format!("http://127.0.0.1:{port}/lineup.m3u"),
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 60,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    };
    let mut jobs = Vec::new();
    for i in 0..6 {
        let (cache, tuner) = (cache.clone(), tuner.clone());
        let ch = channel(None, Some(&format!("http://127.0.0.1:{port}/{i}.png")));
        jobs.push(tokio::spawn(async move { cache.get(&ch, &tuner).await }));
    }
    for j in jobs {
        j.await.unwrap().unwrap();
    }
    assert!(
        most.load(Ordering::SeqCst) <= 2,
        "{}",
        most.load(Ordering::SeqCst)
    );
}
