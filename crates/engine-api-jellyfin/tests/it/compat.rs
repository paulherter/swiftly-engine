//! Player compatibility: Range over a real HTTP connection (seeking), the routes the Swiftly
//! player polls, downloads and display preferences.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{MOVIE_SIZE, Req, bytes_of, get, world};
use engine_domain::{Policy, UserRepo};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Wire {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Wire {
    fn h(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// One request on an open (keep-alive) connection; reads exactly Content-Length body bytes
/// (none for HEAD), like a player that seeks by sending several ranges one after another.
async fn exchange(s: &mut TcpStream, method: &str, path: &str, extra: &[(&str, &str)]) -> Wire {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: engine\r\n");
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let head_end = loop {
        let mut chunk = [0u8; 4096];
        let n = s.read(&mut chunk).await.unwrap();
        assert!(n > 0, "connection closed before the head was complete");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8(buf[..head_end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, v)| v.parse().unwrap());
    let want = if method == "HEAD" || status == 304 {
        0
    } else {
        len
    };
    let mut body = buf[head_end..].to_vec();
    while body.len() < want {
        let mut chunk = [0u8; 4096];
        let n = s.read(&mut chunk).await.unwrap();
        assert!(n > 0, "body cut short");
        body.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(body.len(), want, "no bytes beyond Content-Length");
    Wire {
        status,
        headers,
        body,
    }
}

async fn serve(w: &common::World) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

#[tokio::test]
async fn seeking_works_with_sequential_ranges_on_one_connection() {
    let w = world();
    let t = w.login("alice").await;
    let addr = serve(&w).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let url = format!("/Videos/{}/stream?static=true&api_key={t}", w.ep1);
    let all = bytes_of(MOVIE_SIZE);

    // HEAD first: size and range support without a body
    let r = exchange(&mut s, "HEAD", &url, &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.h("accept-ranges"), Some("bytes"));
    assert_eq!(r.h("content-length"), Some("1000"));
    assert!(r.h("last-modified").is_some_and(|v| v.ends_with(" GMT")));
    let etag = r.h("etag").unwrap().to_owned();

    // start of the file, a jump into the middle, the tail (container index), then back
    let steps: &[(&str, usize, usize)] = &[
        ("bytes=0-", 0, 999),
        ("bytes=0-99", 0, 99),
        ("bytes=500-599", 500, 599),
        ("bytes=900-", 900, 999),
        ("bytes=-100", 900, 999),
        ("bytes=-5000", 0, 999),
        ("bytes=250-", 250, 999),
        ("bytes=10-19", 10, 19),
        ("bytes=990-5000", 990, 999),
    ];
    for (range, a, b) in steps {
        let r = exchange(&mut s, "GET", &url, &[("Range", range)]).await;
        assert_eq!(r.status, 206, "{range}");
        assert_eq!(
            r.h("content-range"),
            Some(format!("bytes {a}-{b}/1000").as_str()),
            "{range}"
        );
        assert_eq!(
            r.h("content-length"),
            Some((b - a + 1).to_string().as_str())
        );
        assert_eq!(r.h("accept-ranges"), Some("bytes"));
        assert_eq!(r.body, all[*a..=*b], "{range}");
    }
    // a matching If-Range keeps the range, a stale one gives the whole file
    let r = exchange(
        &mut s,
        "GET",
        &url,
        &[("Range", "bytes=5-9"), ("If-Range", &etag)],
    )
    .await;
    assert_eq!((r.status, r.body.len()), (206, 5));
    let r = exchange(
        &mut s,
        "GET",
        &url,
        &[("Range", "bytes=5-9"), ("If-Range", "\"stale\"")],
    )
    .await;
    assert_eq!((r.status, r.body.len()), (200, MOVIE_SIZE));
    assert!(r.h("content-range").is_none());
    // the Last-Modified date works as If-Range too
    let head = exchange(&mut s, "HEAD", &url, &[]).await;
    let lm = head.h("last-modified").unwrap().to_owned();
    let r = exchange(
        &mut s,
        "GET",
        &url,
        &[("Range", "bytes=5-9"), ("If-Range", &lm)],
    )
    .await;
    assert_eq!((r.status, r.body.len()), (206, 5));
    // several ranges: the whole file (no multipart), as ASP.NET does
    let r = exchange(&mut s, "GET", &url, &[("Range", "bytes=0-1,5-6")]).await;
    assert_eq!((r.status, r.body.len()), (200, MOVIE_SIZE));
    // past the end: 416 with the size, and the connection still works afterwards
    let r = exchange(&mut s, "GET", &url, &[("Range", "bytes=1000-")]).await;
    assert_eq!(r.status, 416);
    assert_eq!(r.h("content-range"), Some("bytes */1000"));
    let r = exchange(&mut s, "GET", &url, &[("Range", "bytes=0-0")]).await;
    assert_eq!((r.status, r.body), (206, vec![0u8]));
    // a HEAD with a Range is 206 with the range length and no body
    let r = exchange(&mut s, "HEAD", &url, &[("Range", "bytes=100-199")]).await;
    assert_eq!(r.status, 206);
    assert_eq!(r.h("content-length"), Some("100"));
    assert_eq!(r.h("content-range"), Some("bytes 100-199/1000"));
}

#[tokio::test]
async fn ext_route_and_authorization_header_serve_ranges_too() {
    let w = world();
    let t = w.login("alice").await;
    let addr = serve(&w).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let hdr = format!(
        "MediaBrowser Token=\"{t}\", Client=\"Swiftly\", Device=\"x\", DeviceId=\"d\", Version=\"1\""
    );
    let r = exchange(
        &mut s,
        "GET",
        &format!("/videos/{}/stream.mkv?static=true", w.ep1),
        &[("Authorization", &hdr), ("Range", "bytes=-4")],
    )
    .await;
    assert_eq!(r.status, 206);
    assert_eq!(r.h("content-type"), Some("video/x-matroska"));
    assert_eq!(r.body, bytes_of(MOVIE_SIZE)[996..]);
}

#[tokio::test]
async fn download_needs_the_permission_and_is_an_attachment() {
    let w = world();
    let t = w.login("alice").await;
    let at = w.root.join("movies/Movie (2020).mkv");
    assert!(at.exists() && !engine_domain::in_use::is_in_use(&at));
    let r = w
        .send(get(&format!("/Items/{}/Download?api_key={t}", w.movie)).header("range", "bytes=0-9"))
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    // The next piece may come later: until then nobody deletes the file.
    assert!(engine_domain::in_use::is_in_use(&at));
    assert_eq!(r.body, bytes_of(MOVIE_SIZE)[..10]);
    let cd = r.headers["content-disposition"].to_str().unwrap();
    assert!(
        cd.starts_with("attachment; filename=\"Movie (2020).mkv\""),
        "{cd}"
    );
    let r = w
        .send(get(&format!("/items/{}/download", w.movie)).token(&t))
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::OK, MOVIE_SIZE));
    // without a token: 401
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&format!("/Items/{}/Download", w.movie))
        })
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // without the permission: 403, also with the key in the query
    let p = Policy {
        enable_content_downloading: false,
        ..Policy::default()
    };
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
    let r = w
        .send(get(&format!("/Items/{}/Download?api_key={t}", w.movie)))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // the stream route is not the download: it keeps working
    let r = w
        .send(get(&format!(
            "/Videos/{}/stream?static=true&api_key={t}",
            w.movie
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn item_file_serves_the_original_without_download_permission() {
    let w = world();
    let t = w.login("alice").await;
    let p = Policy {
        enable_content_downloading: false,
        ..Policy::default()
    };
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
    let r = w
        .send(
            get(&format!("/Items/{}/File", w.movie))
                .token(&t)
                .header("range", "bytes=0-9"),
        )
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE)[..10]);
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&format!("/Items/{}/File", w.movie))
        })
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn polled_routes_answer_like_jellyfin() {
    let w = world();
    let t = w.login("alice").await;
    let r = w.send(get("/SyncPlay/List").token(&t)).await;
    assert_eq!((r.status, r.json()), (StatusCode::OK, json!([])));
    assert_eq!(
        w.send(Req {
            headers: vec![],
            ..get("/SyncPlay/List")
        })
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    for p in ["/Sessions/Capabilities/Full", "/Sessions/Capabilities"] {
        let r = w
            .send(
                get(p)
                    .method(Method::POST)
                    .token(&t)
                    .json(json!({"PlayableMediaTypes": ["Video"]})),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{p}");
    }
    let r = w.send(get("/Sessions").token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json().is_array());
    let r = w.send(get("/Sessions?deviceId=nope").token(&t)).await;
    assert_eq!(r.json(), json!([]));
    // a user without an avatar: 404, for the own id and for another
    for id in [w.alice, w.bob] {
        let r = w
            .send(get(&format!("/Users/{id}/Images/Primary")).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    // plugin routes of other servers: 404, no matter the case
    for p in ["/JellyTwiggy/Items/abc/Watchers", "/jellytwiggy/x"] {
        let r = w.send(get(p).token(&t)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{p}");
    }
    // /MediaSegments is served (no segments found yet for this episode)
    let r = w
        .send(get(&format!("/MediaSegments/{}", w.ep1)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["Items"].is_array());
}

#[tokio::test]
async fn display_preferences_are_stored_per_user_and_client() {
    let w = world();
    let (ta, tb) = (w.login("alice").await, w.login("bob").await);
    let uid = w.alice;
    let q = ["userId=", uid.to_string().as_str(), "&client=swiftly"].concat();
    // defaults first
    let r = w
        .send(get(&format!("/DisplayPreferences/swiftly?{q}")).token(&ta))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let d = r.json();
    assert_eq!(
        (d["Id"].as_str(), d["Client"].as_str()),
        (Some("swiftly"), Some("swiftly"))
    );
    assert_eq!(d["SortBy"], "SortName");
    assert_eq!(d["CustomPrefs"], json!({}));
    // store
    let body = json!({"Id": "swiftly", "SortBy": "DateCreated", "SortOrder": "Descending",
        "CustomPrefs": {"tvhome": "x"}, "Client": "swiftly"});
    let r = w
        .send(
            get(&format!("/DisplayPreferences/swiftly?{q}"))
                .method(Method::POST)
                .token(&ta)
                .json(body),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let d = w
        .send(get(&format!("/DisplayPreferences/swiftly?{q}")).token(&ta))
        .await
        .json();
    assert_eq!(d["SortBy"], "DateCreated");
    assert_eq!(d["CustomPrefs"]["tvhome"], "x");
    // another client of the same user and another user see the defaults
    let d = w
        .send(
            get(&format!(
                "/DisplayPreferences/swiftly?userId={uid}&client=other"
            ))
            .token(&ta),
        )
        .await
        .json();
    assert_eq!(d["SortBy"], "SortName");
    let d = w
        .send(get("/DisplayPreferences/swiftly?client=swiftly").token(&tb))
        .await
        .json();
    assert_eq!(d["SortBy"], "SortName");
    // userId defaults to the token's user
    let d = w
        .send(get("/DisplayPreferences/swiftly?client=swiftly").token(&ta))
        .await
        .json();
    assert_eq!(d["SortBy"], "DateCreated");
    // bob can not read or write alice's
    let r = w
        .send(get(&format!("/DisplayPreferences/swiftly?{q}")).token(&tb))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // a missing client is a 400, junk is refused
    let r = w.send(get("/DisplayPreferences/swiftly").token(&ta)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(
            get(&format!("/DisplayPreferences/swiftly?{q}"))
                .method(Method::POST)
                .token(&ta)
                .json(json!([1])),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // saving the user configuration keeps them, and the user DTO does not show them
    let r = w
        .send(
            get(&format!("/Users/{uid}/Configuration"))
                .method(Method::POST)
                .token(&ta)
                .json(json!({"PlayDefaultAudioTrack": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let d = w
        .send(get("/DisplayPreferences/swiftly?client=swiftly").token(&ta))
        .await
        .json();
    assert_eq!(d["SortBy"], "DateCreated");
    let me = w.send(get("/Users/Me").token(&ta)).await.json();
    assert!(
        !me["Configuration"]
            .to_string()
            .contains("DisplayPreferences")
    );
    assert_eq!(me["Configuration"]["PlayDefaultAudioTrack"], false);
}

#[tokio::test]
async fn display_preferences_ids_caps_config_strip_and_anonymous_user_images() {
    let w = world();
    let ta = w.login("alice").await;
    let uid = w.alice;
    // a 32-char library GUID works as the id
    let guid = "0123456789abcdef0123456789abcdef";
    let qs = format!("userId={uid}&client=swiftly");
    let r = w
        .send(
            get(&format!("/DisplayPreferences/{guid}?{qs}"))
                .method(Method::POST)
                .token(&ta)
                .json(json!({"SortBy": "Name"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let d = w
        .send(get(&format!("/DisplayPreferences/{guid}?{qs}")).token(&ta))
        .await
        .json();
    assert_eq!(
        (d["SortBy"].as_str(), d["Id"].as_str()),
        (Some("Name"), Some(guid))
    );
    // a client-supplied _DisplayPreferences in the configuration is dropped
    let r = w
        .send(
            get(&format!("/Users/{uid}/Configuration"))
                .method(Method::POST)
                .token(&ta)
                .json(json!({"_DisplayPreferences": {"swiftly|evil": {"SortBy": "Evil"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let d = w
        .send(get(&format!("/DisplayPreferences/evil?{qs}")).token(&ta))
        .await
        .json();
    assert_eq!(d["SortBy"], "SortName");
    // the stored one survived
    let d = w
        .send(get(&format!("/DisplayPreferences/{guid}?{qs}")).token(&ta))
        .await
        .json();
    assert_eq!(d["SortBy"], "Name");
    // the whole map is capped at 128 KiB
    let big = "x".repeat(15_000);
    let mut statuses = Vec::new();
    for i in 0..10 {
        let r = w
            .send(
                get(&format!("/DisplayPreferences/big{i}?{qs}"))
                    .method(Method::POST)
                    .token(&ta)
                    .json(json!({"CustomPrefs": {"k": big}})),
            )
            .await;
        statuses.push(r.status);
    }
    assert_eq!(statuses[0], StatusCode::NO_CONTENT);
    assert_eq!(
        *statuses.last().unwrap(),
        StatusCode::BAD_REQUEST,
        "{statuses:?}"
    );
    // concurrent saves do not lose entries
    let bodies = ["c0", "c1", "c2", "c3"];
    let posts = bodies.map(|n| {
        w.send(
            get(&format!("/DisplayPreferences/{n}?{qs}"))
                .method(Method::POST)
                .token(&ta)
                .json(json!({"SortBy": n})),
        )
    });
    let rs = futures_util::future::join_all(posts).await;
    // the cap may refuse these after the fill above; only check that no accepted save is lost
    for (n, r) in bodies.iter().zip(rs) {
        if r.status == StatusCode::NO_CONTENT {
            let d = w
                .send(get(&format!("/DisplayPreferences/{n}?{qs}")).token(&ta))
                .await
                .json();
            assert_eq!(d["SortBy"], *n);
        }
    }
    // user images are anonymous and always 404
    for id in [w.alice, w.bob] {
        let r = w
            .send(Req {
                headers: vec![],
                ..get(&format!("/Users/{id}/Images/Primary"))
            })
            .await;
        assert_eq!((r.status, r.body.len()), (StatusCode::NOT_FOUND, 0));
    }
}

#[tokio::test]
async fn socket_path_matches_case_insensitively() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let w = world();
    let t = w.login("alice").await;
    let addr = serve(&w).await;
    for path in ["/socket", "/Socket", "/SOCKET"] {
        let req = format!("ws://{addr}{path}?api_key={t}&deviceId=dev-1")
            .into_client_request()
            .unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        // the server speaks first (ForceKeepAlive) or stays quiet; the upgrade itself is the proof
        drop(tokio::time::timeout(std::time::Duration::from_millis(100), ws.next()).await);
    }
}

#[tokio::test]
async fn item_file_takes_the_key_in_the_query() {
    // Finamp plays music from /Items/{id}/File?ApiKey=…; headers are not sent there.
    let w = world();
    let t = w.login("alice").await;
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&format!("/Items/{}/File?ApiKey={t}", w.movie))
        })
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::OK, MOVIE_SIZE));
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&format!("/Items/{}/File", w.movie))
        })
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
