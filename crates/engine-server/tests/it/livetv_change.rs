//! A Live TV source gets another name or address: what stays the same keeps its favourites, an address that does not
//! answer changes nothing, and nothing secret of an address is ever shown again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use axum::Router;
use axum::http::{Method, StatusCode};
use engine_server::{App, Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login, now_ms, upstream_on, wait_for, xmltv_stamp};

const ADMIN: &str = "/swiftly/v1/admin/livetv";
const CHANNELS: &str = "/swiftly/v1/livetv/channels";
const SECRET: &str = "sesam77";

fn start(r: &Path) -> App {
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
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
    boot_with_key(&cfg, default_scanner(), None)
}

/// The addresses as the database holds them.
fn sources(r: &Path, table: &str) -> Vec<String> {
    let c = rusqlite::Connection::open(r.join("config/engine.db")).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    let mut st = c
        .prepare(if table == "tuner" {
            "SELECT source FROM live_tuner"
        } else {
            "SELECT source FROM live_guide"
        })
        .unwrap();
    st.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

async fn add(rt: &Router, t: &str, kind: &str, name: &str, source: &str) -> Value {
    let (st, v) = call(
        rt,
        Method::POST,
        &format!("{ADMIN}/{kind}"),
        Some(t),
        Some(json!({"name": name, "source": source})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

async fn change(rt: &Router, t: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    call(rt, Method::PUT, uri, Some(t), Some(body)).await
}

fn id_of(page: &Value, name: &str) -> String {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .and_then(|c| c["id"].as_str())
        .unwrap_or_else(|| panic!("{name} is not in {page}"))
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn another_playlist_address_keeps_the_favourites_of_the_same_channels() {
    let tmp = tempfile::tempdir().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let list = |rows: &[(&str, &str, &str)]| {
        let mut m = "#EXTM3U\n".to_owned();
        for (id, name, file) in rows {
            m.push_str(&format!(
                "#EXTINF:-1 tvg-id=\"{id}\",{name}\n{base}/{file}\n"
            ));
        }
        m.into_bytes()
    };
    let new_path = format!("/get.php?username=u&password={SECRET}&type=m3u_plus");
    upstream_on(
        l,
        vec![
            (
                "/old.m3u".into(),
                "audio/x-mpegurl",
                list(&[
                    ("eins.de", "Eins", "1.ts"),
                    ("zwei.de", "Zwei", "2.ts"),
                    ("drei.de", "Drei", "3.ts"),
                ]),
            ),
            (
                new_path.clone(),
                "audio/x-mpegurl",
                list(&[
                    ("zwei.de", "Zwei", "new/2.ts"),
                    ("eins.de", "Eins", "new/1.ts"),
                    ("neu.de", "Neu", "new/4.ts"),
                ]),
            ),
            (
                "/empty.m3u".into(),
                "audio/x-mpegurl",
                b"#EXTM3U\n".to_vec(),
            ),
        ],
    )
    .await;
    let app = start(tmp.path());
    let rt = &app.router;
    let (_, t) = login(rt).await;
    let made = add(rt, &t, "tuners", "Alt", &format!("{base}/old.m3u")).await;
    let uri = format!("{ADMIN}/tuners/{}", made["id"].as_str().unwrap());
    let before = wait_for(rt, CHANNELS, &t, |v| v["total"] == 3).await;
    let zwei = id_of(&before, "Zwei");
    let (st, _) = call(
        rt,
        Method::PUT,
        &format!("{CHANNELS}/{zwei}/favorite"),
        Some(&t),
        None,
    )
    .await;
    assert!(st.is_success());

    // Wrong address, empty list, no answer at all, not allowed: a clear reason, and all is as it was.
    let closed = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}/x.m3u?password={SECRET}", l.local_addr().unwrap())
    };
    for (bad, why) in [
        (format!("{base}/gone.m3u"), "the server answered 404"),
        (format!("{base}/empty.m3u"), "no channels"),
        (closed, "not reachable"),
        ("http://169.254.169.254/a.m3u".into(), "source"),
        ("/etc/passwd".into(), "source"),
    ] {
        let (st, v) = change(rt, &t, &uri, json!({"name": "Neu", "source": bad})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert!(v["message"].as_str().unwrap().contains(why), "{bad}: {v}");
        assert!(!v.to_string().contains(SECRET), "{v}");
    }
    let (_, ov) = call(rt, Method::GET, ADMIN, Some(&t), None).await;
    assert_eq!(ov["tuners"][0]["name"], "Alt");
    assert_eq!(ov["tuners"][0]["channels"], 3);
    assert_eq!(ov["tuners"][0]["lastError"], Value::Null);
    assert_eq!(
        sources(tmp.path(), "tuner"),
        [format!("{base}/old.m3u")],
        "the old address stays"
    );

    // An address that answers: the answer already has the new channels.
    let (st, v) = change(
        rt,
        &t,
        &uri,
        json!({"name": " Neu ", "source": format!("{base}{new_path}")}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((&v["id"], &v["name"]), (&made["id"], &json!("Neu")));
    assert_eq!(v["channels"], 3);
    assert_eq!(v["source"], format!("{base}/…"));
    let (_, after) = call(rt, Method::GET, CHANNELS, Some(&t), None).await;
    assert_eq!(after["total"], 3, "{after}");
    assert_eq!(id_of(&after, "Zwei"), zwei);
    assert_eq!(id_of(&after, "Eins"), id_of(&before, "Eins"));
    id_of(&after, "Neu");
    let (_, fav) = call(
        rt,
        Method::GET,
        &format!("{CHANNELS}?favorite=true"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!((&fav["total"], id_of(&fav, "Zwei")), (&json!(1), zwei));

    // Nothing shows the secret; what is shown may come back and means: leave the address.
    let (_, ov) = call(rt, Method::GET, ADMIN, Some(&t), None).await;
    assert!(!ov.to_string().contains(SECRET), "{ov}");
    let shown = ov["tuners"][0]["source"].clone();
    let whole = [format!("{base}{new_path}")];
    for body in [
        json!({"name": "Heim", "source": shown}),
        json!({"name": "Heim"}),
    ] {
        let (st, v) = change(rt, &t, &uri, body).await;
        assert_eq!((st, &v["name"]), (StatusCode::OK, &json!("Heim")), "{v}");
        assert_eq!(sources(tmp.path(), "tuner"), whole);
    }
    // Half a masked address is no address.
    let half = format!("{}x", shown.as_str().unwrap());
    let (st, _) = change(rt, &t, &uri, json!({"name": "Heim", "source": half})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(sources(tmp.path(), "tuner"), whole);

    // Who may not, and what is not there.
    let (st, _) = call(rt, Method::PUT, &uri, None, Some(json!({"name": "x"}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = change(rt, &t, &uri, json!({"name": " "})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let none = format!("{ADMIN}/tuners/00000000-0000-4000-8000-000000000000");
    let (st, _) = change(rt, &t, &none, json!({"name": "x"})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    app.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guide_changes_only_when_the_new_one_has_a_programme() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    let app = start(r);
    let rt = &app.router;
    let (_, t) = login(rt).await;
    let now = now_ms();
    let hour = now - now % 3_600_000;
    let guide = |file: &str, hours: i64| {
        let mut g = "<tv><channel id=\"a\"><display-name>A</display-name></channel>".to_owned();
        for h in 0..hours {
            g.push_str(&format!(
                "<programme start=\"{}\" stop=\"{}\" channel=\"a\"><title>{h}</title></programme>",
                xmltv_stamp(hour + h * 3_600_000),
                xmltv_stamp(hour + (h + 1) * 3_600_000)
            ));
        }
        g.push_str("</tv>");
        std::fs::write(r.join("config").join(file), g).unwrap();
        r.join("config").join(file).canonicalize().unwrap()
    };
    let (old, new, empty) = (guide("a.xml", 5), guide("b.xml", 7), guide("c.xml", 0));
    let made = add(rt, &t, "guides", "Alt", &old.to_string_lossy()).await;
    let uri = format!("{ADMIN}/guides/{}", made["id"].as_str().unwrap());
    wait_for(rt, ADMIN, &t, |v| v["guides"][0]["programs"] == 5).await;

    let (st, v) = change(rt, &t, &uri, json!({"name": "Neu", "source": empty})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (_, ov) = call(rt, Method::GET, ADMIN, Some(&t), None).await;
    assert_eq!(
        (&ov["guides"][0]["name"], &ov["guides"][0]["programs"]),
        (&json!("Alt"), &json!(5))
    );

    let (st, v) = change(rt, &t, &uri, json!({"name": "Neu", "source": new})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        (&v["id"], &v["name"], &v["programs"]),
        (&made["id"], &json!("Neu"), &json!(7))
    );
    // A path holds no login: it is shown as it is.
    assert_eq!(v["source"], json!(new));

    // With a fallback below it the chain is read as always, in the background.
    let read_at = v["lastOk"].clone();
    let (st, v) = call(
        rt,
        Method::POST,
        &format!("{ADMIN}/guides"),
        Some(&t),
        Some(json!({"name": "Reserve", "source": old, "fallbackOf": made["id"]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let main = |v: &Value| {
        let all = v["guides"].as_array().unwrap();
        all.iter().find(|g| g["id"] == made["id"]).unwrap().clone()
    };
    wait_for(rt, ADMIN, &t, |v| main(v)["lastOk"] != read_at).await;
    let (st, v) = change(rt, &t, &uri, json!({"name": "Neu", "source": old})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    wait_for(rt, ADMIN, &t, |v| main(v)["programs"] == 5).await;
    app.close();
}

/// A Jellyfin app adds a list: its answer hides the login too.
#[tokio::test(flavor = "multi_thread")]
async fn the_jellyfin_route_shows_no_login_either() {
    let tmp = tempfile::tempdir().unwrap();
    let app = start(tmp.path());
    let (jf, _) = login(&app.router).await;
    let url = format!("http://127.0.0.1:9/get.php?username=u&password={SECRET}");
    let (st, v) = call(
        &app.router,
        Method::POST,
        "/LiveTv/TunerHosts",
        Some(&jf),
        Some(json!({"Type": "m3u", "Url": url})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["Url"], "http://127.0.0.1:9/…");
    app.close();
}

/// A provider that wants a login before the host.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_with_a_login_is_taken_and_not_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = l.local_addr().unwrap().to_string();
    let list = format!("#EXTM3U\n#EXTINF:-1,Eins\nhttp://{host}/1.ts\n");
    upstream_on(
        l,
        vec![("/a.m3u".into(), "audio/x-mpegurl", list.into_bytes())],
    )
    .await;
    let app = start(tmp.path());
    let rt = &app.router;
    let (_, t) = login(rt).await;
    let source = format!("http://anna:{SECRET}@{host}/a.m3u");
    let made = add(rt, &t, "tuners", "Heim", &source).await;
    assert_eq!(made["source"], format!("http://{host}/…"));
    wait_for(rt, CHANNELS, &t, |v| v["total"] == 1).await;
    let (_, ov) = call(rt, Method::GET, ADMIN, Some(&t), None).await;
    assert!(!ov.to_string().contains(SECRET), "{ov}");
    assert!(!ov.to_string().contains("anna"), "{ov}");
    app.close();
}

/// The favourites of this person by name.
async fn favourites(rt: &Router, t: &str) -> Vec<(String, String)> {
    let uri = format!("{CHANNELS}?favorite=true");
    let (_, v) = call(rt, Method::GET, &uri, Some(t), None).await;
    let text = |x: &Value| x.as_str().unwrap().to_owned();
    let all = v["items"].as_array().unwrap().iter();
    all.map(|c| (text(&c["name"]), text(&c["id"]))).collect()
}

async fn like(rt: &Router, t: &str, channel: &str) {
    let uri = format!("{CHANNELS}/{channel}/favorite");
    let (st, _) = call(rt, Method::PUT, &uri, Some(t), None).await;
    assert!(st.is_success());
}

/// An HDHomeRun that got another address from the router: its channels have nothing but that address, a number and a
/// name, and are still the same ones. "Sport" is there twice and its numbers moved: nobody gets a wrong favourite.
#[tokio::test(flavor = "multi_thread")]
async fn an_hdhomerun_that_moved_keeps_its_favourites() {
    let tmp = tempfile::tempdir().unwrap();
    let device = |names: &'static [(&'static str, &'static str)]| async move {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = l.local_addr().unwrap().to_string();
        let row = |(n, name): &(&str, &str)| json!({"GuideNumber": n, "GuideName": name, "URL": format!("http://{host}/auto/v{n}")});
        let rows: Vec<Value> = names.iter().map(row).collect();
        let lineup = json!(rows).to_string().into_bytes();
        upstream_on(l, vec![("/lineup.json".into(), "application/json", lineup)]).await;
        format!("hdhomerun:{host}")
    };
    let old = device(&[
        ("2.1", "Eins"),
        ("3.1", "Zwei"),
        ("7.1", "Sport"),
        ("8.1", "Sport"),
    ])
    .await;
    let new = device(&[
        ("3.1", "Zwei"),
        ("4.1", "Drei"),
        ("8.1", "Sport"),
        ("9.1", "Sport"),
    ])
    .await;
    let bare = device(&[]).await;
    let app = start(tmp.path());
    let rt = &app.router;
    let (_, t) = login(rt).await;
    let made = add(rt, &t, "tuners", "Tuner", &old).await;
    let uri = format!("{ADMIN}/tuners/{}", made["id"].as_str().unwrap());
    wait_for(rt, ADMIN, &t, |v| v["tuners"][0]["channels"] == 4).await;
    let (_, page) = call(rt, Method::GET, CHANNELS, Some(&t), None).await;
    for name in ["Eins", "Zwei", "Sport"] {
        like(rt, &t, &id_of(&page, name)).await;
    }
    let before = favourites(rt, &t).await;
    assert_eq!(before.len(), 3, "{before:?}");

    // Nothing there, or a tuner that has not looked for channels yet: the old one stays.
    for bad in ["hdhomerun:127.0.0.1:9", bare.as_str()] {
        let (st, v) = change(rt, &t, &uri, json!({"name": "x", "source": bad})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(sources(tmp.path(), "tuner"), std::slice::from_ref(&old));
        assert_eq!(favourites(rt, &t).await, before);
    }

    let (st, v) = change(rt, &t, &uri, json!({"name": "Tuner", "source": new})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((&v["source"], &v["channels"]), (&json!(new), &json!(4)));
    let zwei = ("Zwei".to_owned(), id_of(&page, "Zwei"));
    assert_eq!(favourites(rt, &t).await, [zwei]);

    // Back at the old address everything is as it was.
    let (st, v) = change(rt, &t, &uri, json!({"name": "Tuner", "source": old})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(favourites(rt, &t).await, before);
    app.close();
}

/// A new password stands in the address of the list and of every channel. The list names no guide ids.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_password_keeps_the_favourites_and_a_wrong_one_the_old_address() {
    let tmp = tempfile::tempdir().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let path = |p: &str| format!("/get.php?username=u&password={p}");
    let list = |p: &str, all: &[&str]| {
        let mut m = "#EXTM3U\n".to_owned();
        for (n, name) in all.iter().enumerate() {
            m.push_str(&format!("#EXTINF:-1,{name}\n{base}/live/u/{p}/{n}.ts\n"));
        }
        (path(p), "audio/x-mpegurl", m.into_bytes())
    };
    let routes = vec![
        list("alt1", &["Eins", "Zwei"]),
        list(SECRET, &["Zwei", "Eins"]),
    ];
    upstream_on(l, routes).await;
    let app = start(tmp.path());
    let rt = &app.router;
    let (_, t) = login(rt).await;
    let first = format!("{base}{}", path("alt1"));
    let made = add(rt, &t, "tuners", "Heim", &first).await;
    let uri = format!("{ADMIN}/tuners/{}", made["id"].as_str().unwrap());
    let page = wait_for(rt, CHANNELS, &t, |v| v["total"] == 2).await;
    let eins = [("Eins".to_owned(), id_of(&page, "Eins"))];
    like(rt, &t, &eins[0].1).await;

    let wrong = json!({"name": "Heim", "source": format!("{base}{}", path("falsch"))});
    let (st, v) = change(rt, &t, &uri, wrong).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(sources(tmp.path(), "tuner"), std::slice::from_ref(&first));
    assert_eq!(favourites(rt, &t).await, eins);

    for source in [format!("{base}{}", path(SECRET)), first] {
        let (st, v) = change(rt, &t, &uri, json!({"name": "Heim", "source": source})).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert!(!v.to_string().contains(SECRET), "{v}");
        assert_eq!(v["channels"], 2);
        assert_eq!(favourites(rt, &t).await, eins);
    }
    app.close();
}

/// The provider puts another token into every address each time the list is read, and names no guide ids.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_with_new_addresses_on_every_read_keeps_the_favourites() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tmp = tempfile::tempdir().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let reads = std::sync::Arc::new(AtomicUsize::new(0));
    let count = std::sync::Arc::clone(&reads);
    let list = axum::routing::get(move || {
        let n = count.fetch_add(1, Ordering::SeqCst);
        let mut m = "#EXTM3U\n".to_owned();
        for (i, name) in ["Eins", "Zwei", "Drei"].iter().enumerate() {
            m.push_str(&format!("#EXTINF:-1,{name}\n{base}/{i}.ts?token={n}\n"));
        }
        async move { m }
    });
    let source = format!("http://{}/a.m3u", l.local_addr().unwrap());
    let host = Router::new().route("/a.m3u", list);
    tokio::spawn(async move { axum::serve(l, host).await.unwrap() });

    let app = start(tmp.path());
    let rt = &app.router;
    let (_, t) = login(rt).await;
    let made = add(rt, &t, "tuners", "Heim", &source).await;
    let page = wait_for(rt, CHANNELS, &t, |v| v["total"] == 3).await;
    like(rt, &t, &id_of(&page, "Zwei")).await;
    let before = favourites(rt, &t).await;
    assert_eq!(before.len(), 1);

    let seen = reads.load(Ordering::SeqCst);
    let uri = format!("{ADMIN}/tuners/{}/refresh", made["id"].as_str().unwrap());
    let (st, v) = call(rt, Method::POST, &uri, Some(&t), None).await;
    assert!(st.is_success(), "{v}");
    // The addresses in the database are the ones of the second read.
    let urls = || {
        let c = rusqlite::Connection::open(tmp.path().join("config/engine.db")).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        let mut st = c.prepare("SELECT url FROM live_channel").unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !urls().iter().any(|u| u.ends_with(&format!("token={seen}"))) {
        assert!(std::time::Instant::now() < end, "not read again");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(favourites(rt, &t).await, before);
    let (_, after) = call(rt, Method::GET, CHANNELS, Some(&t), None).await;
    assert_eq!(after["total"], 3, "{after}");
    app.close();
}
