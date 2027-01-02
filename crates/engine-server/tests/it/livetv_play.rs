//! Live TV as a family uses it after leaving Jellyfin: providers that redirect, playlists whose
//! segments lie on another host, and a child with an age limit in a Jellyfin app.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use engine_server::{App, Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login, now_ms, raw, wait_for, xmltv_stamp};

const TS: &[u8] = b"\x47fake-transport-stream-bytes\x47";
const PLAYLIST: &str = "application/vnd.apple.mpegurl";

/// One answer of the made-up provider.
#[derive(Clone)]
pub(super) enum Answer {
    Bytes(&'static str, Vec<u8>),
    /// The bytes, then an open connection that says nothing more (a live channel).
    Endless(&'static str, Vec<u8>),
    /// To this address, with a cookie the target wants back.
    Redirect(String),
    /// The bytes, only for the cookie `Redirect` set.
    WithCookie(&'static str, Vec<u8>),
}

/// A provider on every loopback address, so `127.0.0.1` and `127.0.0.2` are two hosts.
#[derive(Clone)]
pub(super) struct Provider {
    pub port: u16,
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    /// `host path` of every request, in order.
    pub seen: Arc<Mutex<Vec<String>>>,
}

impl Provider {
    pub async fn start() -> Provider {
        let l = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let p = Provider {
            port: l.local_addr().unwrap().port(),
            answers: Arc::default(),
            seen: Arc::default(),
        };
        let me = p.clone();
        let app = Router::new().fallback(move |uri: Uri, h: HeaderMap| {
            let me = me.clone();
            async move { me.answer(&uri, &h) }
        });
        tokio::spawn(async move { axum::serve(l, app).await });
        p
    }

    fn answer(&self, uri: &Uri, h: &HeaderMap) -> Response {
        let host = h[header::HOST].to_str().unwrap().split(':').next().unwrap();
        self.seen
            .lock()
            .unwrap()
            .push(format!("{host} {}", uri.path()));
        match self.answers.lock().unwrap().get(uri.path()) {
            Some(Answer::Bytes(t, b)) => ([(header::CONTENT_TYPE, *t)], b.clone()).into_response(),
            Some(Answer::Endless(t, b)) => {
                use futures_util::StreamExt;
                let b = axum::body::Bytes::from(b.clone());
                let s = futures_util::stream::once(async move { Ok::<_, std::io::Error>(b) })
                    .chain(futures_util::stream::pending());
                (
                    [(header::CONTENT_TYPE, *t)],
                    axum::body::Body::from_stream(s),
                )
                    .into_response()
            }
            Some(Answer::Redirect(to)) => (
                StatusCode::FOUND,
                [
                    (header::LOCATION, to.clone()),
                    (header::SET_COOKIE, "pass=1; Path=/; HttpOnly".to_owned()),
                ],
            )
                .into_response(),
            Some(Answer::WithCookie(t, b))
                if h.get(header::COOKIE).is_some_and(|c| c == "pass=1") =>
            {
                ([(header::CONTENT_TYPE, *t)], b.clone()).into_response()
            }
            Some(Answer::WithCookie(..)) => StatusCode::FORBIDDEN.into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    pub fn on(&self, path: &str, a: Answer) {
        self.answers.lock().unwrap().insert(path.into(), a);
    }

    pub fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }

    pub fn asked(&self, line: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|l| *l == line)
            .count()
    }
}

/// An engine with the channels `(name, address)`, all with the guide id `<name>.de`.
pub(super) struct World {
    pub app: App,
    pub t: String,
    pub v1: String,
    pub ids: Vec<String>,
    _tmp: tempfile::TempDir,
}

pub(super) async fn engine(p: &Provider, private: bool, chans: &[(&str, String)]) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["media", "config"] {
        std::fs::create_dir_all(r.join(d)).unwrap();
    }
    let mut m3u = "#EXTM3U\n".to_owned();
    let mut guide = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><tv>".to_owned();
    let hour = now_ms() - now_ms() % 3_600_000;
    for (i, (name, url)) in chans.iter().enumerate() {
        m3u.push_str(&format!(
            "#EXTINF:-1 tvg-id=\"{name}.de\" tvg-chno=\"{}\",{name}\n{url}\n",
            i + 1
        ));
        guide.push_str(&format!(
            "<channel id=\"{name}.de\"><display-name>{name}</display-name></channel><programme start=\"{}\" stop=\"{}\" channel=\"{name}.de\"><title>Show on {name}</title></programme>",
            xmltv_stamp(hour),
            xmltv_stamp(hour + 2 * 3_600_000)
        ));
    }
    guide.push_str("</tv>");
    p.on(
        "/lineup.m3u",
        Answer::Bytes("audio/x-mpegurl", m3u.into_bytes()),
    );
    p.on("/guide.xml", Answer::Bytes("text/xml", guide.into_bytes()));
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot_with_key(&cfg, default_scanner(), None);
    let (t, v1) = login(&app.router).await;
    for (kind, path) in [("tuners", "/lineup.m3u"), ("guides", "/guide.xml")] {
        let (st, b) = call(
            &app.router,
            Method::POST,
            &format!("/swiftly/v1/admin/livetv/{kind}"),
            Some(&v1),
            Some(json!({"name": "P", "source": p.url("127.0.0.1", path), "allowPrivateStreams": private})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{b}");
    }
    let n = chans.len();
    let list = wait_for(&app.router, "/LiveTv/Channels", &t, |v| {
        v["TotalRecordCount"] == n
    })
    .await;
    wait_for(&app.router, "/swiftly/v1/admin/livetv", &v1, |v| {
        v["guides"][0]["programs"] == n
    })
    .await;
    let ids = list["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["Id"].as_str().unwrap().to_owned())
        .collect();
    World {
        app,
        t,
        v1,
        ids,
        _tmp: tmp,
    }
}

impl World {
    /// Opens a channel in both APIs; the two stream addresses.
    async fn open(&self, id: &str) -> [String; 2] {
        let (st, info) = call(
            &self.app.router,
            Method::POST,
            &format!("/Items/{id}/PlaybackInfo"),
            Some(&self.t),
            Some(json!({"DeviceProfile": {}})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{info}");
        let (st, plan) = call(
            &self.app.router,
            Method::POST,
            "/swiftly/v1/livetv/plan",
            Some(&self.v1),
            Some(json!({"channelId": id})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{plan}");
        [
            info["MediaSources"][0]["TranscodingUrl"]
                .as_str()
                .unwrap()
                .to_owned(),
            plan["url"].as_str().unwrap().to_owned(),
        ]
    }

    async fn bytes(&self, url: &str) -> (StatusCode, Vec<u8>) {
        raw(&self.app.router, Method::GET, url, None, None).await
    }
}

fn segment_lines(playlist: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(playlist)
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(str::to_owned)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirected_channel_plays() {
    let p = Provider::start().await;
    p.on("/live/1.ts", Answer::Redirect("/hop".into()));
    p.on("/hop", Answer::Redirect(p.url("127.0.0.1", "/real.ts")));
    p.on("/real.ts", Answer::WithCookie("video/mp2t", TS.to_vec()));
    // The playlist answers from another folder: its lines are relative to where it really lies.
    p.on("/live/2.m3u8", Answer::Redirect("/edge/9/a.m3u8".into()));
    p.on(
        "/edge/9/a.m3u8",
        Answer::Bytes(PLAYLIST, b"#EXTM3U\n#EXTINF:2,\ns0.ts\n".to_vec()),
    );
    p.on("/edge/9/s0.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    p.on("/loop.ts", Answer::Redirect("/loop.ts".into()));
    let w = engine(
        &p,
        false,
        &[
            ("ts", p.url("127.0.0.1", "/live/1.ts")),
            ("hls", p.url("127.0.0.1", "/live/2.m3u8")),
            ("loop", p.url("127.0.0.1", "/loop.ts")),
        ],
    )
    .await;
    for url in w.open(&w.ids[0]).await {
        let (st, b) = w.bytes(&url).await;
        assert_eq!((st, b.as_slice()), (StatusCode::OK, TS), "{url}");
    }
    assert_eq!(p.asked("127.0.0.1 /real.ts"), 2, "one request per viewer");
    for url in w.open(&w.ids[1]).await {
        let (st, b) = w.bytes(&url).await;
        assert_eq!(st, StatusCode::OK, "{url}");
        let seg = segment_lines(&b).remove(0);
        let (st, b) = w.bytes(&seg).await;
        assert_eq!((st, b.as_slice()), (StatusCode::OK, TS), "{seg}");
    }
    for url in w.open(&w.ids[2]).await {
        let (st, _) = w.bytes(&url).await;
        assert!(st.is_server_error(), "an endless redirect ends: {st}");
    }
    assert!(p.asked("127.0.0.1 /loop.ts") <= 12);
    w.app.close();
}

/// The address says nothing about it and the provider calls it text: the first line does.
#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_nobody_announces_is_still_a_playlist() {
    let p = Provider::start().await;
    let list = b"\xef\xbb\xbf#EXTM3U\n#EXTINF:2,\ns0.ts\n".to_vec();
    p.on("/live/1", Answer::Bytes("text/plain", list.clone()));
    p.on("/live/2", Answer::Bytes("application/octet-stream", list));
    p.on("/live/s0.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    p.on("/live/3", Answer::Bytes("text/plain", TS.to_vec()));
    let w = engine(
        &p,
        false,
        &[
            ("text", p.url("127.0.0.1", "/live/1")),
            ("bytes", p.url("127.0.0.1", "/live/2")),
            ("stream", p.url("127.0.0.1", "/live/3")),
        ],
    )
    .await;
    for id in &w.ids[..2] {
        for url in w.open(id).await {
            let (st, b) = w.bytes(&url).await;
            assert_eq!(st, StatusCode::OK, "{url}");
            let seg = segment_lines(&b).remove(0);
            assert_ne!(seg, "s0.ts", "the line leads through the engine");
            let (st, b) = w.bytes(&seg).await;
            assert_eq!((st, b.as_slice()), (StatusCode::OK, TS), "{seg}");
        }
    }
    // A real stream loses none of its bytes.
    for url in w.open(&w.ids[2]).await {
        let (st, b) = w.bytes(&url).await;
        assert_eq!((st, b.as_slice()), (StatusCode::OK, TS), "{url}");
    }
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guide_can_be_read_in_pages() {
    let p = Provider::start().await;
    p.on("/1.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    let url = p.url("127.0.0.1", "/1.ts");
    let chans = [
        ("a", url.clone()),
        ("b", url.clone() + "?2"),
        ("c", url + "?3"),
    ];
    let w = engine(&p, false, &chans).await;
    let page = async |query: &str| {
        let uri = format!("/LiveTv/Programs?{query}");
        let (st, v) = call(&w.app.router, Method::GET, &uri, Some(&w.t), None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let ids: Vec<String> = v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| format!("{}{}", p["Id"], p["ChannelId"]))
            .collect();
        assert_eq!(v["TotalRecordCount"], 3, "{v}");
        (v["StartIndex"].as_u64().unwrap(), ids)
    };
    let (_, all) = page("Limit=10").await;
    assert_eq!(all.len(), 3);
    assert_eq!(page("Limit=2").await, (0, all[..2].to_vec()));
    assert_eq!(page("StartIndex=2&Limit=2").await, (2, all[2..].to_vec()));
    w.app.close();
}

/// A week of short programmes: more than one answer holds, all of them can be paged to.
#[tokio::test(flavor = "multi_thread")]
async fn a_guide_of_more_than_five_thousand_programmes_is_counted_and_paged_to_its_end() {
    let p = Provider::start().await;
    let url = p.url("127.0.0.1", "/1.ts");
    let chans = [("a", url.clone()), ("b", url + "?2")];
    let w = engine(&p, false, &chans).await;
    let from = now_ms() - now_ms() % 3_600_000 + 2 * 3_600_000;
    let mut xml = "<tv>".to_owned();
    for (c, name) in ["a", "b"].iter().enumerate() {
        for i in 0..3000 {
            let at = from + i * 180_000 + c as i64 * 1000;
            xml.push_str(&format!(
                "<programme start=\"{}\" stop=\"{}\" channel=\"{name}.de\"><title>{name}{i}</title></programme>",
                xmltv_stamp(at),
                xmltv_stamp(at + 180_000)
            ));
        }
    }
    xml.push_str("</tv>");
    p.on("/big.xml", Answer::Bytes("text/xml", xml.into_bytes()));
    let (st, b) = call(
        &w.app.router,
        Method::POST,
        "/swiftly/v1/admin/livetv/guides",
        Some(&w.v1),
        Some(json!({"name": "Big", "source": p.url("127.0.0.1", "/big.xml")})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    wait_for(&w.app.router, "/swiftly/v1/admin/livetv", &w.v1, |v| {
        v["guides"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["programs"] == 6000)
    })
    .await;
    let page = async |query: &str| {
        let uri = format!("/LiveTv/Programs?MaxStartDate=2099-01-01T00:00:00Z&{query}");
        let (st, v) = call(&w.app.router, Method::GET, &uri, Some(&w.t), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["TotalRecordCount"], 6002);
        let items = v["Items"].as_array().unwrap().iter();
        items
            .map(|p| p["Name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(page("").await.len(), 5000);
    assert_eq!(page("StartIndex=2&Limit=3").await, ["a0", "b0", "a1"]);
    assert_eq!(
        page("StartIndex=5999&Limit=10").await,
        ["b2998", "a2999", "b2999"]
    );
    assert!(page("StartIndex=6002").await.is_empty());
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_a_private_address_is_refused() {
    let p = Provider::start().await;
    p.on(
        "/a.ts",
        Answer::Redirect(p.url("127.0.0.2", "/router-page")),
    );
    p.on("/router-page", Answer::Bytes("text/html", TS.to_vec()));
    p.on(
        "/b.ts",
        Answer::Redirect("http://169.254.169.254/latest".into()),
    );
    let w = engine(
        &p,
        false,
        &[
            ("a", p.url("127.0.0.1", "/a.ts")),
            ("b", p.url("127.0.0.1", "/b.ts")),
        ],
    )
    .await;
    for id in &w.ids {
        for url in w.open(id).await {
            assert_eq!(w.bytes(&url).await.0, StatusCode::FORBIDDEN, "{url}");
        }
    }
    assert_eq!(p.asked("127.0.0.1 /a.ts"), 2, "the first address was asked");
    assert_eq!(p.asked("127.0.0.2 /router-page"), 0, "its target never");
    w.app.close();
}

/// A Mac has only 127.0.0.1 on its loopback, every address of 127/8 elsewhere: there a missing one
/// is a fault, and the test runs and fails.
fn has_a_second_host() -> bool {
    let there = !cfg!(target_os = "macos") || std::net::TcpListener::bind("127.0.0.2:0").is_ok();
    if !there {
        eprintln!("SKIPPED: this Mac has no loopback address 127.0.0.2");
    }
    there
}

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_with_segments_on_another_host_plays() {
    if !has_a_second_host() {
        return;
    }
    let p = Provider::start().await;
    p.on(
        "/a.m3u8",
        Answer::Bytes(
            PLAYLIST,
            format!(
                "#EXTM3U\n#EXTINF:2,\n{}\n",
                p.url("127.0.0.2", "/s0.ts?x=1&y=ä")
            )
            .into_bytes(),
        ),
    );
    p.on("/s0.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    let w = engine(&p, true, &[("a", p.url("127.0.0.1", "/a.m3u8"))]).await;
    for url in w.open(&w.ids[0]).await {
        let (_, b) = w.bytes(&url).await;
        let seg = segment_lines(&b).remove(0);
        let (st, b) = w.bytes(&seg).await;
        assert_eq!((st, b.as_slice()), (StatusCode::OK, TS), "{seg}");
    }
    assert_eq!(p.asked("127.0.0.2 /s0.ts"), 2);
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsigned_segment_address_is_refused() {
    let p = Provider::start().await;
    p.on(
        "/a.m3u8",
        Answer::Bytes(PLAYLIST, b"#EXTM3U\n#EXTINF:2,\ns0.ts\n".to_vec()),
    );
    p.on("/s0.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    p.on("/admin", Answer::Bytes("text/html", b"secret".to_vec()));
    let w = engine(&p, true, &[("a", p.url("127.0.0.1", "/a.m3u8"))]).await;
    let mut lines = Vec::new();
    for url in w.open(&w.ids[0]).await {
        lines.push(segment_lines(&w.bytes(&url).await.1).remove(0));
    }
    for seg in &lines {
        // The same host, but an address no playlist named; and the right address without its proof.
        let other = {
            let (head, rest) = seg.split_once("u=").unwrap();
            let (u, tail) = rest.split_once('&').unwrap();
            let last = if u.ends_with('0') { '1' } else { '0' };
            format!("{head}u={}{last}&{tail}", &u[..u.len() - 1])
        };
        assert_ne!(&other, seg);
        let bare: String = {
            let (path, q) = seg.split_once('?').unwrap();
            let q: Vec<&str> = q.split('&').filter(|p| !p.starts_with("k=")).collect();
            format!("{path}?{}", q.join("&"))
        };
        for bad in [other, bare] {
            assert_eq!(w.bytes(&bad).await.0, StatusCode::FORBIDDEN, "{bad}");
        }
    }
    // The proof of one open stream is worth nothing on another one.
    let k = |s: &str| s.split("&k=").nth(1).unwrap()[..64].to_owned();
    let again = segment_lines(&w.bytes(&w.open(&w.ids[0]).await[0]).await.1).remove(0);
    let mixed = again.replace(&k(&again), &k(&lines[0]));
    assert_ne!(mixed, again);
    assert_eq!(w.bytes(&mixed).await.0, StatusCode::FORBIDDEN);
    assert_eq!(p.asked("127.0.0.1 /admin"), 0);
    w.app.close();
}

/// Signs `name` in with a Jellyfin app.
async fn jellyfin_login(app: &Router, name: &str) -> String {
    let req = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header(
            "authorization",
            r#"MediaBrowser Client="T", Device="M", DeviceId="d-kid", Version="1""#,
        )
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            json!({"Username": name, "Pw": "kid-password-1"}).to_string(),
        ))
        .unwrap();
    use http_body_util::BodyExt;
    let res = tower::ServiceExt::oneshot(app.clone(), req).await.unwrap();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&b).unwrap();
    v["AccessToken"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_age_limit_hides_live_tv_in_jellyfin_apps() {
    let p = Provider::start().await;
    p.on("/a.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    p.on(
        "/b.m3u8",
        Answer::Bytes(PLAYLIST, b"#EXTM3U\n#EXTINF:2,\ns0.ts\n".to_vec()),
    );
    p.on("/s0.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    let w = engine(
        &p,
        false,
        &[
            ("one", p.url("127.0.0.1", "/a.ts")),
            ("two", p.url("127.0.0.1", "/b.m3u8")),
        ],
    )
    .await;
    let rt = &w.app.router;
    let (st, made) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&w.v1),
        Some(json!({"name": "kid", "password": "kid-password-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    let kid = made["id"].as_str().unwrap().to_owned();
    let t = jellyfin_login(rt, "kid").await;
    let get = |uri: String| {
        let t = t.clone();
        async move { call(rt, Method::GET, &uri, Some(&t), None).await }
    };
    let id = &w.ids[0];
    let info_uri = |id: &str| format!("/Items/{id}/PlaybackInfo");
    let body = Some(json!({"DeviceProfile": {}}));

    // Before the limit the kid watches: a raw channel, and a playlist with its segment.
    let (_, list) = get("/LiveTv/Channels".into()).await;
    assert_eq!(list["TotalRecordCount"], 2);
    let (_, progs) = get("/LiveTv/Programs".into()).await;
    let program = progs["Items"][0]["Id"].as_str().unwrap().to_owned();
    let mut open = Vec::new();
    for id in &w.ids {
        let (_, info) = call(rt, Method::POST, &info_uri(id), Some(&t), body.clone()).await;
        let url = info["MediaSources"][0]["TranscodingUrl"].as_str().unwrap();
        let (st, b) = w.bytes(url).await;
        assert_eq!(st, StatusCode::OK);
        open.push(url.to_owned());
        if url.contains("m3u8") {
            open.push(segment_lines(&b).remove(0));
        }
    }
    assert_eq!(open.len(), 3);

    let limit = |v: Value| {
        let (uri, v1) = (format!("/swiftly/v1/admin/users/{kid}"), w.v1.clone());
        async move {
            let (st, b) = call(rt, Method::PATCH, &uri, Some(&v1), Some(v)).await;
            assert_eq!(st, StatusCode::OK, "{b}");
        }
    };
    limit(json!({"parentalRating": "PG"})).await;

    for uri in [
        "/LiveTv/Channels",
        "/LiveTv/Channels?isFavorite=false&addCurrentProgram=true",
        "/LiveTv/Programs",
        "/LiveTv/Programs/Recommended?isAiring=true",
    ] {
        let (st, v) = get(uri.into()).await;
        assert_eq!(
            (st, &v["TotalRecordCount"], &v["Items"]),
            (StatusCode::OK, &json!(0), &json!([])),
            "{uri}"
        );
    }
    let (_, v) = call(
        rt,
        Method::POST,
        "/LiveTv/Programs",
        Some(&t),
        Some(json!({"ChannelIds": [id]})),
    )
    .await;
    assert_eq!(v["Items"], json!([]), "the guide grid asks by POST");
    let (_, v) = get("/LiveTv/Info".into()).await;
    assert_eq!(v["IsEnabled"], false, "{v}");
    for uri in [
        format!("/LiveTv/Channels/{id}"),
        format!("/LiveTv/Programs/{program}"),
        info_uri(id),
        info_uri(&program),
    ] {
        assert_eq!(get(uri.clone()).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
    for (uri, b) in [
        (info_uri(id), body.clone()),
        ("/LiveStreams/Open".into(), Some(json!({"ItemId": id}))),
        (format!("/UserFavoriteItems/{id}"), None),
    ] {
        let (st, v) = call(rt, Method::POST, &uri, Some(&t), b).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}: {v}");
    }
    for url in &open {
        assert_eq!(w.bytes(url).await.0, StatusCode::NOT_FOUND, "{url}");
    }
    // The parent is untouched, and the kid gets everything back when the limit goes.
    let (_, v) = call(rt, Method::GET, "/LiveTv/Channels", Some(&w.t), None).await;
    assert_eq!(v["TotalRecordCount"], 2);
    limit(json!({"parentalRating": ""})).await;
    assert_eq!(
        get("/LiveTv/Channels".into()).await.1["TotalRecordCount"],
        2
    );
    // Without the right to play, the list stays and the stream does not.
    limit(json!({"enableMediaPlayback": false})).await;
    let (st, _) = call(rt, Method::POST, &info_uri(id), Some(&t), body.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Without the Live TV right, not even through `PlaybackInfo`, which is no Live TV route.
    limit(json!({"enableMediaPlayback": true, "enableLiveTvAccess": false})).await;
    let (st, _) = call(rt, Method::POST, &info_uri(id), Some(&t), body).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn jellyfin_apps_find_live_tv_among_the_views() {
    let p = Provider::start().await;
    p.on("/a.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    let w = engine(&p, false, &[("a", p.url("127.0.0.1", "/a.ts"))]).await;
    let rt = &w.app.router;
    let live = |v: Value| -> Vec<Value> {
        v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["CollectionType"] == "livetv")
            .cloned()
            .collect()
    };
    let (_, v) = call(rt, Method::GET, "/UserViews", Some(&w.t), None).await;
    let view = live(v);
    assert_eq!(view.len(), 1);
    assert_eq!(view[0]["Name"], "Live TV");
    assert_eq!(view[0]["Type"], "UserView");
    let (_, v) = call(rt, Method::GET, "/UserViews", Some(&w.t), None).await;
    assert_eq!(live(v), view, "the same id every time");
    // The entry opens like any other view.
    let uri = format!("/Items/{}", view[0]["Id"].as_str().unwrap());
    let (st, v) = call(rt, Method::GET, &uri, Some(&w.t), None).await;
    assert_eq!((st, &v["Name"]), (StatusCode::OK, &json!("Live TV")));
    let uri = "/UserViews?includeExternalContent=false";
    let (_, v) = call(rt, Method::GET, uri, Some(&w.t), None).await;
    assert!(live(v).is_empty());

    let (_, made) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&w.v1),
        Some(json!({"name": "kid", "password": "kid-password-1"})),
    )
    .await;
    let kid = format!("/swiftly/v1/admin/users/{}", made["id"].as_str().unwrap());
    let t = jellyfin_login(rt, "kid").await;
    for (patch, shown) in [
        (json!({}), 1),
        (json!({"parentalRating": "PG"}), 0),
        (json!({"parentalRating": ""}), 1),
        (json!({"enableLiveTvAccess": false}), 0),
    ] {
        call(rt, Method::PATCH, &kid, Some(&w.v1), Some(patch.clone())).await;
        let (_, v) = call(rt, Method::GET, "/UserViews", Some(&t), None).await;
        assert_eq!(live(v).len(), shown, "{patch}");
    }
    w.app.close();
}

// ---- channels as HLS -------------------------------------------------------------------------

/// Twelve seconds of a made channel as a transport stream.
fn made(video: &str, audio: &str) -> Vec<u8> {
    let mut a = "-v error -f lavfi -i testsrc=duration=12:size=320x240:rate=25 -f lavfi -i sine=duration=12"
        .split(' ')
        .collect::<Vec<_>>();
    a.extend(["-c:v", video, "-pix_fmt", "yuv420p", "-g", "25", "-bf", "0"]);
    a.extend(["-c:a", audio, "-ac", "2", "-f", "mpegts", "pipe:1"]);
    let out = Command::new("ffmpeg").args(a).output().unwrap();
    assert!(
        out.status.success() && out.stdout.len() > 10_000,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// The checksum of every picture packet, in order.
fn pictures(ts: &[u8]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.ts"), ts).unwrap();
    let out = Command::new("ffmpeg")
        .args("-v error -f mpegts -i a.ts -map 0:v -c copy -f framemd5 -".split(' '))
        .current_dir(dir.path())
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#'))
        // stream, dts, pts, duration, size, hash, then the side data: its hash is the same for all.
        .map(|l| l.split(',').nth(5).unwrap().trim().to_owned())
        .collect()
}

fn codecs(ts: &[u8]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.ts"), ts).unwrap();
    let out = Command::new("ffprobe")
        .args("-v error -show_entries stream=codec_name -of csv=p=0 a.ts".split(' '))
        .current_dir(dir.path())
        .output()
        .unwrap();
    let mut v: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim_matches(',').to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// What the web player sends.
fn browser() -> Value {
    json!({"containers": ["hls"], "videoCodecs": ["h264"], "audioCodecs": ["aac", "mp3"]})
}

/// What a Jellyfin app on Apple's player sends, in short.
fn av_player() -> Value {
    json!({
        "DirectPlayProfiles": [{"Type": "Video", "Container": "mp4,m4v,mov", "VideoCodec": "h264,hevc", "AudioCodec": "aac,ac3"}],
        "TranscodingProfiles": [{"Type": "Video", "Protocol": "hls", "Container": "ts", "VideoCodec": "h264", "AudioCodec": "aac"}],
    })
}

impl World {
    async fn plan(&self, body: Value) -> (StatusCode, Value) {
        let uri = "/swiftly/v1/livetv/plan";
        call(
            &self.app.router,
            Method::POST,
            uri,
            Some(&self.v1),
            Some(body),
        )
        .await
    }

    async fn info(&self, id: &str, profile: Value) -> Value {
        let (st, v) = call(
            &self.app.router,
            Method::POST,
            &format!("/Items/{id}/PlaybackInfo"),
            Some(&self.t),
            Some(json!({"DeviceProfile": profile})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v
    }

    /// Plays the playlist: its text and the bytes of all its segments.
    async fn watch(&self, url: &str) -> (String, Vec<u8>) {
        let (st, list) = self.bytes(url).await;
        assert_eq!(st, StatusCode::OK, "{url}");
        let mut all = Vec::new();
        for seg in segment_lines(&list) {
            let (st, b) = self.bytes(&seg).await;
            assert_eq!(st, StatusCode::OK, "{seg}");
            all.extend(b);
        }
        (String::from_utf8(list).unwrap(), all)
    }

    fn feeds(&self) -> usize {
        self.app
            .core
            .as_ref()
            .unwrap()
            .live_feeds()
            .unwrap()
            .running()
    }

    async fn convert_pictures(&self, on: bool) {
        let (st, v) = call(
            &self.app.router,
            Method::PATCH,
            "/swiftly/v1/admin/transcoding",
            Some(&self.v1),
            Some(json!({"enabled": on})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_client_gets_the_same_answer_as_before() {
    let p = Provider::start().await;
    // AC3, the case a browser gets converted.
    let ts = made("libx264", "ac3");
    p.on("/a.ts", Answer::Bytes("video/mp2t", ts.clone()));
    let w = engine(&p, false, &[("a", p.url("127.0.0.1", "/a.ts"))]).await;
    let id = &w.ids[0];
    let (st, plan) = w.plan(json!({"channelId": id})).await;
    assert_eq!(st, StatusCode::OK);
    let url = plan["url"].as_str().unwrap();
    let sid = plan["streamId"].as_str().unwrap();
    assert!(url.starts_with(&format!("/swiftly/v1/livetv/streams/{sid}/stream.ts?sig=")));
    assert_eq!(plan["method"], "direct_stream");
    assert_eq!(plan["container"], "mpegts");
    let mut keys: Vec<_> = plan.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "channel",
            "container",
            "expiresAt",
            "isLive",
            "method",
            "sourceId",
            "streamId",
            "url"
        ]
    );
    assert_eq!(p.asked("127.0.0.1 /a.ts"), 0, "the plan opens nothing");
    assert_eq!(w.bytes(url).await.1, ts);

    // The Jellyfin way of a client that says nothing about itself.
    let v = w.info(id, json!({})).await;
    let src = &v["MediaSources"][0];
    let sid = src["LiveStreamId"].as_str().unwrap();
    let url = src["TranscodingUrl"].as_str().unwrap();
    assert!(url.starts_with(&format!("/LiveTv/LiveStreamFiles/{sid}/stream.ts?api_key=")));
    assert_eq!(src["DirectStreamUrl"], src["TranscodingUrl"]);
    assert_eq!(src["MediaStreams"], json!([]));
    assert_eq!(src["TranscodingSubProtocol"], "http");
    assert_eq!(p.asked("127.0.0.1 /a.ts"), 1, "only the plays count");
    assert_eq!(w.feeds(), 0);
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn ac3_becomes_aac_and_the_picture_is_copied() {
    let p = Provider::start().await;
    for (i, sound) in ["ac3", "mp2", "aac"].iter().enumerate() {
        p.on(
            &format!("/{i}.ts"),
            Answer::Endless("video/mp2t", made("libx264", sound)),
        );
    }
    let w = engine(
        &p,
        false,
        &[
            ("ac3", p.url("127.0.0.1", "/0.ts")),
            ("mp2", p.url("127.0.0.1", "/1.ts")),
            ("aac", p.url("127.0.0.1", "/2.ts")),
        ],
    )
    .await;
    w.convert_pictures(false).await;
    for (i, id) in w.ids.iter().enumerate() {
        let (st, plan) = w.plan(json!({"channelId": id, "accept": browser()})).await;
        assert_eq!(st, StatusCode::OK, "{plan}");
        assert_eq!(plan["container"], "hls");
        assert_eq!(plan["method"], "remux_audio");
        let (list, ts) = w.watch(plan["url"].as_str().unwrap()).await;
        assert!(!list.contains("ENDLIST"), "a channel does not end");
        assert_eq!(codecs(&ts), ["aac", "h264"], "channel {i}");
        let (was, is) = (pictures(&made("libx264", "aac")), pictures(&ts));
        let mut kinds = was.clone();
        kinds.sort();
        kinds.dedup();
        assert!(kinds.len() > 250, "the pictures can be told apart");
        // The first playlist holds at least two segments of two seconds, 25 pictures a second.
        assert!(is.len() >= 100, "{} pictures", is.len());
        assert!(
            was.windows(is.len()).any(|x| x == is),
            "every picture is the station's own, in order"
        );
    }
    // A Jellyfin app on Apple's player gets the same, with the tracks named.
    let v = w.info(&w.ids[0], av_player()).await;
    let src = &v["MediaSources"][0];
    assert_eq!(src["TranscodingSubProtocol"], "hls");
    assert_eq!(src["SupportsDirectStream"], false);
    assert_eq!(src["MediaStreams"][0]["Codec"], "h264");
    assert_eq!(src["MediaStreams"][1]["Codec"], "ac3");
    let (_, ts) = w.watch(src["TranscodingUrl"].as_str().unwrap()).await;
    assert_eq!(codecs(&ts), ["aac", "h264"]);
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn mpeg2_without_conversion_says_why() {
    let p = Provider::start().await;
    p.on(
        "/a.ts",
        Answer::Endless("video/mp2t", made("mpeg2video", "mp2")),
    );
    let w = engine(&p, false, &[("a", p.url("127.0.0.1", "/a.ts"))]).await;
    w.convert_pictures(false).await;
    let ask = json!({"channelId": w.ids[0], "accept": browser()});
    let (st, v) = w.plan(ask.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "live_format_unsupported");
    assert_eq!(v["message"], "Läuft in Swiftly Player");
    let v = w.info(&w.ids[0], av_player()).await;
    assert_eq!(v["ErrorCode"], "NoCompatibleStream");
    assert_eq!(v["MediaSources"], json!([]));
    assert_eq!(w.feeds(), 0);
    assert_eq!(p.asked("127.0.0.1 /a.ts"), 1, "looked once, then known");
    // Allowed by the admin: the picture is converted.
    w.convert_pictures(true).await;
    let (st, plan) = w.plan(ask).await;
    assert_eq!((st, &plan["method"]), (StatusCode::OK, &json!("transcode")));
    let (_, ts) = w.watch(plan["url"].as_str().unwrap()).await;
    assert_eq!(codecs(&ts), ["aac", "h264"]);
    w.app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn two_viewers_open_one_connection_and_the_feed_ends_after_the_last() {
    let p = Provider::start().await;
    p.on(
        "/a.ts",
        Answer::Endless("video/mp2t", made("libx264", "ac3")),
    );
    p.on(
        "/b.ts",
        Answer::Endless("video/mp2t", made("libx264", "ac3")),
    );
    let w = engine(
        &p,
        false,
        &[
            ("a", p.url("127.0.0.1", "/a.ts")),
            ("b", p.url("127.0.0.1", "/b.ts")),
        ],
    )
    .await;
    let ask = |id: &str| json!({"channelId": id, "accept": browser()});
    let (one, two) = tokio::join!(w.plan(ask(&w.ids[0])), w.info(&w.ids[0], av_player()));
    let (one, two) = (one.1, two["MediaSources"][0].clone());
    let (a, b) = tokio::join!(
        w.watch(one["url"].as_str().unwrap()),
        w.watch(two["TranscodingUrl"].as_str().unwrap())
    );
    assert!(!a.1.is_empty() && !b.1.is_empty());
    assert_eq!((p.asked("127.0.0.1 /a.ts"), w.feeds()), (1, 1));

    let ended = async |n: usize| {
        for _ in 0..80 {
            if w.feeds() == n {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        false
    };
    let sid = two["LiveStreamId"].as_str().unwrap();
    let uri = format!("/LiveStreams/Close?liveStreamId={sid}");
    call(&w.app.router, Method::POST, &uri, Some(&w.t), None).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(w.feeds(), 1, "one still watches");
    assert_eq!(
        w.bytes(one["url"].as_str().unwrap()).await.0,
        StatusCode::OK
    );
    // The same device zaps: the former channel lets go at once, its address is dead.
    let (st, next) = w.plan(ask(&w.ids[1])).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ended(1).await);
    let old = w.bytes(one["url"].as_str().unwrap()).await.0;
    assert_eq!(old, StatusCode::UNAUTHORIZED);
    w.watch(next["url"].as_str().unwrap()).await;
    let uri = format!(
        "/swiftly/v1/livetv/streams/{}",
        next["streamId"].as_str().unwrap()
    );
    call(&w.app.router, Method::DELETE, &uri, Some(&w.v1), None).await;
    assert!(ended(0).await, "the last viewer left");
    w.app.close();
}

impl World {
    /// The running answer of a stream address after its first bytes.
    async fn tune_in(&self, url: &str) -> axum::body::BodyDataStream {
        use futures_util::StreamExt;
        let req = axum::http::Request::builder()
            .uri(url)
            .body(axum::body::Body::empty())
            .unwrap();
        let res = tower::ServiceExt::oneshot(self.app.router.clone(), req)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{url}");
        let mut body = res.into_body().into_data_stream();
        let first = tokio::time::timeout(Duration::from_secs(10), body.next()).await;
        assert_eq!(&first.unwrap().unwrap().unwrap()[..], TS);
        body
    }
}

/// Did this running answer end within `wait`?
async fn ended(body: &mut axum::body::BodyDataStream, wait: Duration) -> bool {
    use futures_util::StreamExt;
    !matches!(
        tokio::time::timeout(wait, body.next()).await,
        Err(_) | Ok(Some(Ok(_)))
    )
}

/// The address of an open channel carries its own proof, so it could leave the house. It answers there only
/// while the person may use the server from outside.
#[tokio::test(flavor = "multi_thread")]
async fn a_channel_address_follows_the_person_out_of_the_house_only_if_they_may() {
    let p = Provider::start().await;
    p.on("/a.ts", Answer::Bytes("video/mp2t", TS.to_vec()));
    let w = engine(&p, false, &[("a", p.url("127.0.0.1", "/a.ts"))]).await;
    let rt = &w.app.router;
    let new = json!({"name": "kim", "password": "kim-password-1"});
    let (_, made) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&w.v1),
        Some(new),
    )
    .await;
    let kim = format!("/swiftly/v1/admin/users/{}", made["id"].as_str().unwrap());
    let sign_in = json!({"username": "kim", "password": "kim-password-1", "deviceId": "k1"});
    let (_, v) = call(
        rt,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(sign_in),
    )
    .await;
    let (st, plan) = call(
        rt,
        Method::POST,
        "/swiftly/v1/livetv/plan",
        v["token"].as_str(),
        Some(json!({"channelId": w.ids[0]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    let url = plan["url"].as_str().unwrap();
    let from = |ip: [u8; 4]| {
        let peer = std::net::SocketAddr::from((ip, 50_000));
        let req = axum::http::Request::builder()
            .uri(url)
            .extension(axum::extract::ConnectInfo(peer))
            .body(axum::body::Body::empty())
            .unwrap();
        async move {
            let res = tower::ServiceExt::oneshot(rt.clone(), req).await;
            res.unwrap().status()
        }
    };
    let (home, away) = ([192, 168, 1, 20], [203, 0, 113, 9]);
    assert_eq!(from(away).await, StatusCode::OK);
    let off = json!({"enableRemoteAccess": false});
    let (st, b) = call(rt, Method::PATCH, &kim, Some(&w.v1), Some(off)).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(from(away).await, StatusCode::FORBIDDEN);
    assert_eq!(from(home).await, StatusCode::OK);
    w.app.close();
}

/// A channel sent as it comes is one endless answer: a limit set while it runs ends it, not only
/// the next address the player asks for.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_channel_ends_with_the_right_to_watch_it() {
    let p = Provider::start().await;
    p.on("/a.ts", Answer::Endless("video/mp2t", TS.to_vec()));
    let mut w = engine(&p, false, &[("a", p.url("127.0.0.1", "/a.ts"))]).await;
    let id = w.ids[0].clone();
    let [mut parents, mut parents_v1] = {
        let [a, b] = w.open(&id).await;
        [w.tune_in(&a).await, w.tune_in(&b).await]
    };
    let boss = w.v1.clone();
    let rt = w.app.router.clone();
    let (st, made) = call(
        &rt,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&boss),
        Some(json!({"name": "kid", "password": "kid-password-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    let kid = format!("/swiftly/v1/admin/users/{}", made["id"].as_str().unwrap());
    let set = |v: Value| {
        let (rt, boss, kid) = (rt.clone(), boss.clone(), kid.clone());
        async move {
            let (st, b) = call(&rt, Method::PATCH, &kid, Some(&boss), Some(v)).await;
            assert_eq!(st, StatusCode::OK, "{b}");
        }
    };
    // From here on `w.open` is the kid's, in both APIs.
    w.t = jellyfin_login(&rt, "kid").await;
    let (_, v) = call(
        &rt,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(json!({"username": "kid", "password": "kid-password-1", "deviceId": "k1"})),
    )
    .await;
    w.v1 = v["token"].as_str().unwrap().to_owned();
    let closed = json!([{"day": "Everyday", "startMinute": 0, "endMinute": 0}]);
    for (limit, undo) in [
        (
            json!({"parentalRating": "PG"}),
            json!({"parentalRating": "", "blockUnratedItems": []}),
        ),
        (
            json!({"enableLiveTvAccess": false}),
            json!({"enableLiveTvAccess": true}),
        ),
        (
            json!({"enableMediaPlayback": false}),
            json!({"enableMediaPlayback": true}),
        ),
        (
            json!({"accessSchedules": closed}),
            json!({"accessSchedules": []}),
        ),
    ] {
        let mut running = Vec::new();
        for url in w.open(&id).await {
            running.push(w.tune_in(&url).await);
        }
        set(json!({"enableContentDownloading": false})).await;
        for b in &mut running {
            assert!(
                !ended(b, Duration::from_millis(300)).await,
                "a change beside it ends nothing"
            );
        }
        set(limit.clone()).await;
        for b in &mut running {
            assert!(ended(b, Duration::from_secs(5)).await, "{limit}");
        }
        set(undo).await;
        set(json!({"enableContentDownloading": true})).await;
    }

    // A new password from the administrator: the old devices lose the channel and its address.
    let urls = w.open(&id).await;
    let mut running = Vec::new();
    for url in &urls {
        running.push(w.tune_in(url).await);
    }
    let (st, b) = call(
        &rt,
        Method::POST,
        &format!("{kid}/password"),
        Some(&boss),
        Some(json!({"password": "kid-password-2"})),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{b}");
    for b in &mut running {
        assert!(ended(b, Duration::from_secs(5)).await);
    }
    for url in &urls {
        assert_eq!(w.bytes(url).await.0, StatusCode::UNAUTHORIZED, "{url}");
    }
    for b in [&mut parents, &mut parents_v1] {
        assert!(
            !ended(b, Duration::from_millis(300)).await,
            "the parents watch on"
        );
    }
    w.app.close();
}
