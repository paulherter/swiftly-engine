//! LIVE-4: the built-in broadcaster list, the guide chain (primary, fallback) and the health
//! check, on a real store and local fake servers. No network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_db::{DbOptions, Store};
use engine_domain::Id;
use engine_livetv::refresh::{refresh_guide_auto, refresh_guide_chain, refresh_tuner};
use engine_livetv::{GuideSource, Health, LiveTvStore, Tuner, health, preset};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Routes = Arc<Mutex<HashMap<String, (u16, String)>>>;

/// A tiny HTTP server: path -> (status, body), changeable while it runs.
async fn serve() -> (u16, Routes) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let routes: Routes = Arc::default();
    let r = Arc::clone(&routes);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = l.accept().await else {
                return;
            };
            let r = Arc::clone(&r);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (code, body) = r
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or((404, String::new()));
                let msg = format!(
                    "HTTP/1.1 {code} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(msg.as_bytes()).await;
            });
        }
    });
    (port, routes)
}

fn set(routes: &Routes, path: &str, code: u16, body: &str) {
    routes
        .lock()
        .unwrap()
        .insert(path.to_owned(), (code, body.to_owned()));
}

fn stamp(ms: i64) -> String {
    let secs = ms / 1000;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}{:02}{:02}{:02} +0000",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// An XMLTV guide of `n` channels, each with one programme from `start` to `start + 2 h`.
fn guide(n: usize, start: i64, title: &str) -> String {
    let mut s = String::from("<?xml version=\"1.0\"?><tv>");
    for i in 0..n {
        s += &format!("<channel id=\"c{i}.de\"><display-name>C{i}</display-name></channel>");
    }
    for i in 0..n {
        s += &format!(
            "<programme start=\"{}\" stop=\"{}\" channel=\"c{i}.de\"><title>{title}</title></programme>",
            stamp(start),
            stamp(start + 7_200_000)
        );
    }
    s + "</tv>"
}

const H: i64 = 3_600_000;
const NOW: i64 = 1_800_000_000_000;

fn store() -> Arc<dyn LiveTvStore> {
    Arc::new(Store::new())
}

fn add_guide(
    s: &Arc<dyn LiveTvStore>,
    port: u16,
    path: &str,
    fallback_of: Option<Id>,
    position: i64,
    min: i64,
) -> Id {
    let id = Id::from_bytes(rand_bytes());
    s.add_guide(GuideSource {
        id,
        name: path.to_owned(),
        source: format!("http://127.0.0.1:{port}{path}"),
        refresh_minutes: 360,
        last_ok: None,
        last_error: None,
        program_count: 0,
        preset: None,
        fallback_of,
        position,
        min_channels: min,
    })
    .unwrap();
    id
}

fn rand_bytes() -> [u8; 16] {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&N.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    b[8] = 0xAB;
    b
}

fn count(s: &Arc<dyn LiveTvStore>, id: Id) -> i64 {
    s.guide(id).unwrap().unwrap().program_count
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preset_tuner_reads_its_playlist_from_the_binary_without_network() {
    let s = store();
    let p = preset::get(preset::OEFFIS).unwrap();
    let id = Id::from_bytes(rand_bytes());
    s.add_tuner(Tuner {
        id,
        name: p.name.clone(),
        source: preset::source_of(&p.id),
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: Some(p.id.clone()),
    })
    .unwrap();
    let rep = refresh_tuner(&s, id, &[], NOW).await.unwrap();
    assert_eq!(rep.changed, 19);
    let ch = s.channels().unwrap();
    assert_eq!(ch.len(), 19);
    let zdf = ch.iter().find(|c| c.name == "ZDF").unwrap();
    assert!(zdf.geo_de);
    assert_eq!(zdf.note(), Some("nur in Deutschland"));
    assert_eq!(zdf.health, Health::Unknown);
    let erste = ch.iter().find(|c| c.name == "Das Erste").unwrap();
    assert!(!erste.geo_de && erste.note().is_none());
    assert_eq!(erste.guide_id.as_deref(), Some("Das.Erste.de"));
    // A second read changes nothing.
    assert_eq!(refresh_tuner(&s, id, &[], NOW).await.unwrap().changed, 0);
    assert_eq!(s.tuner(id).unwrap().unwrap().last_error, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_primary_hands_over_to_the_fallback_and_the_primary_wins_back() {
    let s = store();
    let (port, routes) = serve().await;
    // The primary only has programmes from three days ago.
    set(&routes, "/a.xml", 200, &guide(30, NOW - 72 * H, "old"));
    set(&routes, "/b.xml", 200, &guide(30, NOW - H, "fallback"));
    let a = add_guide(&s, port, "/a.xml", None, 0, 20);
    let b = add_guide(&s, port, "/b.xml", Some(a), 1, 20);

    let out = refresh_guide_chain(&s, a, &[], NOW).await.unwrap();
    assert_eq!(out.used, Some(b));
    assert_eq!(out.failures.len(), 1);
    assert!(out.failures[0].1.contains("older than 24 hours"));
    assert_eq!(count(&s, a), 0);
    assert_eq!(count(&s, b), 30);
    assert!(s.guide(a).unwrap().unwrap().last_error.is_some());
    assert_eq!(s.guide(b).unwrap().unwrap().last_error, None);

    // The primary recovers: it is used again and the fallback's copy is dropped (no doubles).
    set(&routes, "/a.xml", 200, &guide(30, NOW - H, "primary"));
    let out = refresh_guide_chain(&s, b, &[], NOW).await.unwrap();
    assert_eq!(out.used, Some(a));
    assert_eq!(count(&s, a), 30);
    assert_eq!(count(&s, b), 0);
    let shown = s.programs(&["c1.de".to_owned()], NOW, NOW + H, 10).unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "primary");
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_too_small_or_dead_primaries_never_replace_the_last_good_guide() {
    let s = store();
    let (port, routes) = serve().await;
    set(&routes, "/a.xml", 200, &guide(30, NOW - H, "good"));
    let a = add_guide(&s, port, "/a.xml", None, 0, 20);
    let b = add_guide(&s, port, "/b.xml", Some(a), 1, 20);
    set(&routes, "/b.xml", 200, &guide(30, NOW - H, "fallback"));
    assert_eq!(
        refresh_guide_chain(&s, a, &[], NOW).await.unwrap().used,
        Some(a)
    );
    assert_eq!(count(&s, a), 30);

    for (code, body, why) in [
        (
            200,
            "<?xml version=\"1.0\"?><tv></tv>".to_owned(),
            "no programmes",
        ),
        (200, guide(3, NOW - H, "tiny"), "only 3 channels"),
        (500, String::new(), "answered 500"),
        (200, "not xml at all".to_owned(), "not"),
    ] {
        set(&routes, "/a.xml", code, &body);
        // The fallback is dead too, so nothing is usable.
        set(&routes, "/b.xml", 503, "");
        let out = refresh_guide_chain(&s, a, &[], NOW + 2 * H).await.unwrap();
        assert_eq!(out.used, None, "{why}");
        assert_eq!(out.failures.len(), 2);
        assert!(
            out.failures[0]
                .1
                .contains(why.split(' ').next_back().unwrap()),
            "{:?}",
            out.failures
        );
        assert_eq!(count(&s, a), 30, "last good stays: {why}");
        let _ = b;
    }
    // The single-source entry point reports the failure instead of storing anything.
    assert!(refresh_guide_auto(&s, a, &[], NOW + 2 * H).await.is_err());
    assert_eq!(count(&s, a), 30);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guide_without_a_chain_is_taken_as_it_comes() {
    let s = store();
    let (port, routes) = serve().await;
    // Old programmes are fine for a plain guide the admin added alone (unchanged behaviour).
    set(&routes, "/a.xml", 200, &guide(2, NOW - 3 * H, "plain"));
    let a = add_guide(&s, port, "/a.xml", None, 0, 1);
    refresh_guide_auto(&s, a, &[], NOW).await.unwrap();
    assert_eq!(count(&s, a), 2);
}

/// A preset-flagged tuner whose playlist (served locally) lists channels on the local server.
async fn health_setup(paths: &[&str]) -> (Arc<dyn LiveTvStore>, Routes, Vec<Id>, Id) {
    let s = store();
    let (port, routes) = serve().await;
    let mut m3u = String::from("#EXTM3U\n");
    for (i, p) in paths.iter().enumerate() {
        m3u += &format!(
            "#EXTINF:-1 tvg-id=\"s{i}.de\" tvg-chno=\"{}\",Sender {i}\nhttp://127.0.0.1:{port}{p}\n",
            i + 1
        );
        set(&routes, p, 200, "#EXTM3U\n#EXT-X-VERSION:3\n");
    }
    set(&routes, "/list.m3u", 200, &m3u);
    let tid = Id::from_bytes(rand_bytes());
    s.add_tuner(Tuner {
        id: tid,
        name: "t".into(),
        source: format!("http://127.0.0.1:{port}/list.m3u"),
        allow_private: true,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: Some("test".into()),
    })
    .unwrap();
    refresh_tuner(&s, tid, &[], NOW).await.unwrap();
    let ids = s.channels().unwrap().into_iter().map(|c| c.id).collect();
    (s, routes, ids, tid)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_channel_is_marked_stays_in_the_list_and_comes_back() {
    let (s, routes, ids, _) = health_setup(&["/a.m3u8", "/b.m3u8", "/c.m3u8"]).await;
    assert!(health::due(&s, NOW).unwrap());
    set(&routes, "/b.m3u8", 404, "");
    let r = health::run(&s, NOW, true, Duration::ZERO).await.unwrap();
    assert_eq!((r.checked, r.ok, r.dead, r.geo), (3, 2, 1, 0));
    let ch = s.channels().unwrap();
    assert_eq!(ch.len(), 3, "never deleted");
    let b = ch.iter().find(|c| c.name == "Sender 1").unwrap();
    assert_eq!(b.health, Health::Dead);
    assert_eq!(b.note(), Some("Sender antwortet nicht"));
    assert_eq!(b.health_at, Some(NOW));
    assert_eq!(ch.iter().filter(|c| c.health == Health::Ok).count(), 2);
    // Not due again right away, due after 6 hours.
    assert!(!health::due(&s, NOW + H).unwrap());
    assert!(health::due(&s, NOW + 6 * H).unwrap());
    // The channel answers again: marked ok, same id.
    set(&routes, "/b.m3u8", 200, "#EXTM3U\n");
    health::run(&s, NOW + 6 * H, true, Duration::ZERO)
        .await
        .unwrap();
    let again = s.channel(b.id).unwrap().unwrap();
    assert_eq!(again.health, Health::Ok);
    assert!(again.note().is_none());
    assert!(ids.contains(&again.id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_germany_only_channel_says_so_and_a_page_that_is_no_playlist_is_dead() {
    let (s, routes, _, tid) = health_setup(&["/a.m3u8", "/b.m3u8", "/c.m3u8"]).await;
    let port = s
        .tuner(tid)
        .unwrap()
        .unwrap()
        .source
        .rsplit(':')
        .next()
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    s.set_channel_flags(tid, vec![(format!("http://127.0.0.1:{port}/a.m3u8"), true)])
        .unwrap();
    set(&routes, "/a.m3u8", 500, "");
    set(&routes, "/b.m3u8", 403, "");
    set(&routes, "/c.m3u8", 200, "<html>login</html>");
    let r = health::run(&s, NOW, true, Duration::ZERO).await;
    // Nothing is fine here: that looks like the engine being offline, so nothing is stored.
    assert!(r.is_err());
    assert!(
        s.channels()
            .unwrap()
            .iter()
            .all(|c| c.health == Health::Unknown)
    );
    set(&routes, "/a.m3u8", 403, "");
    set(&routes, "/c.m3u8", 200, "#EXTM3U");
    health::run(&s, NOW, true, Duration::ZERO).await.unwrap();
    let ch = s.channels().unwrap();
    let a = ch.iter().find(|c| c.name == "Sender 0").unwrap();
    assert_eq!(
        (a.health, a.note()),
        (Health::Geo, Some("nur in Deutschland"))
    );
    let b = ch.iter().find(|c| c.name == "Sender 1").unwrap();
    assert_eq!(
        b.health,
        Health::Dead,
        "403 on a channel not known as Germany-only is dead"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_preset_channels_are_checked_and_a_public_guard_refuses_the_lan() {
    let s = store();
    let (port, routes) = serve().await;
    set(&routes, "/x.m3u8", 200, "#EXTM3U");
    set(
        &routes,
        "/list.m3u",
        200,
        &format!("#EXTM3U\n#EXTINF:-1,Own\nhttp://127.0.0.1:{port}/x.m3u8\n"),
    );
    let tid = Id::from_bytes(rand_bytes());
    s.add_tuner(Tuner {
        id: tid,
        name: "own".into(),
        source: format!("http://127.0.0.1:{port}/list.m3u"),
        allow_private: true,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    })
    .unwrap();
    refresh_tuner(&s, tid, &[], NOW).await.unwrap();
    assert!(!health::due(&s, NOW).unwrap());
    let r = health::run(&s, NOW, true, Duration::ZERO).await.unwrap();
    assert_eq!(r.checked, 0);
    // The guard: a LAN address is never probed when the LAN is not allowed.
    let h = health::probe(
        &format!("http://127.0.0.1:{port}/x.m3u8"),
        false,
        false,
        Duration::ZERO,
    )
    .await;
    assert_eq!(h, Health::Dead);
    let h = health::probe(
        &format!("http://127.0.0.1:{port}/x.m3u8"),
        false,
        true,
        Duration::ZERO,
    )
    .await;
    assert_eq!(h, Health::Ok);
}

fn add_tuner(s: &Arc<dyn LiveTvStore>, port: u16, path: &str) -> Id {
    let id = Id::from_bytes(rand_bytes());
    s.add_tuner(Tuner {
        id,
        name: path.to_owned(),
        source: format!("http://127.0.0.1:{port}{path}"),
        allow_private: true,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    })
    .unwrap();
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_answer_of_the_provider_takes_no_channel_and_no_guide_away() {
    let s = store();
    let (port, routes) = serve().await;
    set(
        &routes,
        "/l.m3u",
        200,
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"c0.de\",Eins\nhttp://tv.example/1.ts\n",
    );
    set(&routes, "/g.xml", 200, &guide(1, NOW - H, "good"));
    let t = add_tuner(&s, port, "/l.m3u");
    let g = add_guide(&s, port, "/g.xml", None, 0, 1);
    refresh_tuner(&s, t, &[], NOW).await.unwrap();
    refresh_guide_auto(&s, g, &[], NOW).await.unwrap();
    let id = s.channels().unwrap()[0].id;

    set(&routes, "/g.xml", 200, "<?xml version=\"1.0\"?><tv></tv>");
    assert!(refresh_guide_auto(&s, g, &[], NOW).await.is_err());
    assert_eq!(count(&s, g), 1);
    for body in ["", "#EXTM3U\n"] {
        set(&routes, "/l.m3u", 200, body);
        assert!(refresh_tuner(&s, t, &[], NOW).await.is_err(), "{body:?}");
        let left: Vec<Id> = s.channels().unwrap().iter().map(|c| c.id).collect();
        assert_eq!(left, [id], "the same channel, so its favourites stay");
        assert!(s.tuner(t).unwrap().unwrap().last_error.is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_playlist_keeps_the_channels() {
    let s = store();
    let (port, routes) = serve().await;
    let one = "#EXTM3U\n#EXTINF:-1,Eins\nhttp://tv.example/1.ts\n";
    set(&routes, "/l.m3u", 200, one);
    let t = add_tuner(&s, port, "/l.m3u");
    refresh_tuner(&s, t, &[], NOW).await.unwrap();
    let id = s.channels().unwrap()[0].id;
    set(&routes, "/l.m3u", 200, "");
    assert!(refresh_tuner(&s, t, &[], NOW).await.is_err());
    let left: Vec<Id> = s.channels().unwrap().iter().map(|c| c.id).collect();
    assert_eq!(left, [id]);
}

const DAY: i64 = 24 * H;
const EINS: &str = "#EXTM3U\n#EXTINF:-1,Eins\nhttp://tv.example/1.ts\n";
const BOTH: &str = "#EXTM3U\n#EXTINF:-1,Eins\nhttp://tv.example/1.ts\n\
                    #EXTINF:-1,Zwei\nhttp://tv.example/2.ts\n";

fn id_of(s: &Arc<dyn LiveTvStore>, name: &str) -> Option<Id> {
    let all = s.channels().unwrap();
    all.into_iter().find(|c| c.name == name).map(|c| c.id)
}

/// Favourites hang on the id of a channel: a provider that leaves one out for a while must not take
/// it away for good. Meanwhile nobody sees or plays it.
#[tokio::test(flavor = "multi_thread")]
async fn a_channel_that_is_missing_for_a_while_comes_back_as_the_same_one() {
    let s = store();
    let (port, routes) = serve().await;
    set(&routes, "/l.m3u", 200, BOTH);
    let t = add_tuner(&s, port, "/l.m3u");
    refresh_tuner(&s, t, &[], NOW).await.unwrap();
    let zwei = id_of(&s, "Zwei").unwrap();
    s.set_channel_health(zwei, Some("dead"), NOW).unwrap();

    set(&routes, "/l.m3u", 200, EINS);
    let gone = refresh_tuner(&s, t, &[], NOW + H).await.unwrap();
    assert_eq!(gone.removed, 1);
    let still = refresh_tuner(&s, t, &[], NOW + 2 * H).await.unwrap();
    assert_eq!((still.changed, still.removed), (0, 0), "told once");
    assert_eq!(s.channels().unwrap().len(), 1);
    assert!(s.channel(zwei).unwrap().is_none());
    assert_eq!(s.tuner(t).unwrap().unwrap().channel_count, 1);
    assert!(s.channel_health().unwrap().is_empty());

    set(&routes, "/l.m3u", 200, BOTH);
    refresh_tuner(&s, t, &[], NOW + 5 * DAY).await.unwrap();
    assert_eq!(id_of(&s, "Zwei"), Some(zwei));
    assert!(s.channel(zwei).unwrap().is_some());

    // A source that is removed takes all of it along at once, also what is missing.
    set(&routes, "/l.m3u", 200, EINS);
    refresh_tuner(&s, t, &[], NOW + 6 * DAY).await.unwrap();
    let old = s.tuner(t).unwrap().unwrap();
    s.remove_tuner(t).unwrap();
    s.add_tuner(old).unwrap();
    set(&routes, "/l.m3u", 200, BOTH);
    refresh_tuner(&s, t, &[], NOW + 6 * DAY + H).await.unwrap();
    assert!(id_of(&s, "Zwei").is_some_and(|id| id != zwei));
}

/// Thirty days that were lived through, not two readings of a clock that lie far apart.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_channel_goes_after_thirty_days_and_not_because_the_clock_jumped() {
    let s = store();
    let (port, routes) = serve().await;
    set(&routes, "/l.m3u", 200, BOTH);
    let t = add_tuner(&s, port, "/l.m3u");
    refresh_tuner(&s, t, &[], NOW).await.unwrap();
    let zwei = id_of(&s, "Zwei");
    let missing = async |from: i64, days: i64| {
        set(&routes, "/l.m3u", 200, EINS);
        for day in 0..=days {
            refresh_tuner(&s, t, &[], from + day * DAY).await.unwrap();
        }
        set(&routes, "/l.m3u", 200, BOTH);
        refresh_tuner(&s, t, &[], from + days * DAY + H)
            .await
            .unwrap();
        id_of(&s, "Zwei")
    };
    // The clock runs ten years ahead for a moment.
    set(&routes, "/l.m3u", 200, EINS);
    refresh_tuner(&s, t, &[], NOW + H).await.unwrap();
    refresh_tuner(&s, t, &[], NOW + 3650 * DAY).await.unwrap();
    refresh_tuner(&s, t, &[], NOW + 2 * H).await.unwrap();
    set(&routes, "/l.m3u", 200, BOTH);
    refresh_tuner(&s, t, &[], NOW + 3 * H).await.unwrap();
    assert_eq!(id_of(&s, "Zwei"), zwei, "the clock jumped");

    assert_eq!(missing(NOW + DAY, 29).await, zwei, "29 days");
    let new = missing(NOW + 40 * DAY, 30).await;
    assert!(new.is_some() && new != zwei, "30 days");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_description_shows_its_line_breaks_and_the_next_read_stores_them() {
    let s = store();
    let (port, routes) = serve().await;
    let raw = r#"Sport.\n\nMit \"Nein\"…\r\nEnde"#;
    let clean = "Sport.\n\nMit \"Nein\"…\nEnde";
    let xml = guide(1, NOW - H, "a").replace("</title>", &format!("</title><desc>{raw}</desc>"));
    set(&routes, "/a.xml", 200, &xml);
    let g = add_guide(&s, port, "/a.xml", None, 0, 1);
    refresh_guide_auto(&s, g, &[], NOW).await.unwrap();
    let ids = ["c0.de".to_owned()];
    let one = || s.programs(&ids, NOW, NOW + H, 1).unwrap().remove(0);
    assert_eq!(one().overview.as_deref(), Some(clean));

    // As a version before stored it.
    let mut old = one();
    old.overview = Some(raw.to_owned());
    old.hash = "before".to_owned();
    s.apply_programs(g, vec![old.clone()], vec![], vec![])
        .unwrap();
    assert_eq!(one().overview.as_deref(), Some(clean), "in the guide");
    let single = s.program(old.id).unwrap().unwrap();
    assert_eq!(single.overview.as_deref(), Some(clean), "on its own");
    refresh_guide_auto(&s, g, &[], NOW + H).await.unwrap();
    assert_ne!(one().hash, "before", "the next read writes it");
    assert_eq!(one().overview.as_deref(), Some(clean));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_guides_with_the_same_channel_show_each_programme_once() {
    let s = store();
    let (port, routes) = serve().await;
    set(&routes, "/a.xml", 200, &guide(1, NOW - H, "a"));
    // The second guide starts ten minutes later and knows the evening too.
    let late = guide(1, NOW - H + 600_000, "b");
    let evening = guide(1, NOW + 5 * H, "evening");
    let more = evening.split_once("<programme").unwrap().1;
    let both = late.replace("</tv>", &format!("<programme{more}"));
    set(&routes, "/b.xml", 200, &both);
    for path in ["/a.xml", "/b.xml"] {
        let g = add_guide(&s, port, path, None, 0, 1);
        refresh_guide_auto(&s, g, &[], NOW).await.unwrap();
    }
    let ids = ["c0.de".to_owned()];
    let titles = |limit| -> Vec<String> {
        let rows = s.programs(&ids, NOW, NOW + 24 * H, limit).unwrap();
        rows.into_iter().map(|p| p.title).collect()
    };
    assert_eq!(titles(10), ["a", "evening"]);
    assert_eq!(
        titles(2),
        ["a", "evening"],
        "what runs now and what is next"
    );
}

/// The list has a new token in every address and leaves a channel out once.
#[tokio::test(flavor = "multi_thread")]
async fn a_channel_that_was_missing_once_is_the_same_one_at_its_new_address() {
    let s = store();
    let (port, routes) = serve().await;
    let list = |token: &str, names: &[&str]| {
        let mut m = "#EXTM3U\n".to_owned();
        for n in names {
            m += &format!("#EXTINF:-1,{n}\nhttp://tv.example/{n}.ts?token={token}\n");
        }
        m
    };
    let tid = Id::from_bytes(rand_bytes());
    s.add_tuner(Tuner {
        id: tid,
        name: "own".into(),
        source: format!("http://127.0.0.1:{port}/l.m3u"),
        allow_private: true,
        allow_overlay: false,
        refresh_minutes: 720,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    })
    .unwrap();
    let read = async |text: String| -> HashMap<String, Id> {
        set(&routes, "/l.m3u", 200, &text);
        refresh_tuner(&s, tid, &[], NOW).await.unwrap();
        let all = s.channels().unwrap();
        all.into_iter().map(|c| (c.name, c.id)).collect()
    };
    let first = read(list("1", &["Eins", "Zwei", "Drei"])).await;
    let without = read(list("2", &["Eins", "Drei"])).await;
    assert_eq!(without.len(), 2);
    assert_eq!(read(list("3", &["Eins", "Zwei", "Drei"])).await, first);
    // Another one of the same name does not change who is who.
    let twice = read(list("4", &["Eins", "Zwei", "Drei", "Eins"])).await;
    assert_eq!(twice["Zwei"], first["Zwei"]);
}

/// `(channel, start, end)` in hours from now, each with its place in the list as the title.
async fn stored_guide(rows: &[(&str, i64, i64)]) -> Arc<dyn LiveTvStore> {
    let s = store();
    let (port, routes) = serve().await;
    let mut xml = "<tv><channel id=\"c0.de\"><display-name>c0</display-name></channel>".to_owned();
    for (i, (ch, from, to)) in rows.iter().enumerate() {
        xml.push_str(&format!(
            "<programme start=\"{}\" stop=\"{}\" channel=\"{ch}\"><title>{i}</title></programme>",
            stamp(NOW + from * H),
            stamp(NOW + to * H)
        ));
    }
    xml.push_str("</tv>");
    set(&routes, "/g.xml", 200, &xml);
    let g = add_guide(&s, port, "/g.xml", None, 0, 1);
    refresh_guide_auto(&s, g, &[], NOW).await.unwrap();
    s
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_guide_is_cut_by_time_and_not_after_the_first_channels() {
    let s = stored_guide(&[
        ("a", 0, 1),
        ("a", 1, 2),
        ("a", 2, 3),
        ("b", 0, 1),
        ("b", 1, 2),
        ("b", 2, 3),
    ])
    .await;
    let ids = ["a".to_owned(), "b".to_owned()];
    let got = |limit| -> Vec<(String, i64)> {
        let rows = s.programs(&ids, NOW, NOW + 24 * H, limit).unwrap();
        let mut v: Vec<_> = rows
            .into_iter()
            .map(|p| (p.xml_channel, (p.start - NOW) / H))
            .collect();
        v.sort();
        v
    };
    let both = |hours: i64| -> Vec<(String, i64)> {
        let of = |c: &str| (0..hours).map(|h| (c.to_owned(), h)).collect::<Vec<_>>();
        [of("a"), of("b")].concat()
    };
    assert_eq!(got(4), both(2));
    assert_eq!(got(6), both(3));
}

#[tokio::test(flavor = "multi_thread")]
async fn programmes_of_one_guide_do_not_lie_over_each_other() {
    // The first one runs into the second; the third lies after a gap, which stays.
    let s = stored_guide(&[("c0.de", -1, 2), ("c0.de", 1, 3), ("c0.de", 5, 6)]).await;
    let ids = ["c0.de".to_owned()];
    let got = |from: i64, to: i64| -> Vec<(String, i64, i64)> {
        let rows = s.programs(&ids, NOW + from, NOW + to, 10).unwrap();
        rows.into_iter()
            .map(|p| (p.title, (p.start - NOW) / H, (p.end - NOW) / H))
            .collect()
    };
    let row = |t: &str, a, b| (t.to_owned(), a, b);
    assert_eq!(
        got(0, 24 * H),
        [row("0", -1, 1), row("1", 1, 3), row("2", 5, 6)]
    );
    // On air in an hour and a half: one programme.
    let at = H + H / 2;
    assert_eq!(got(at, at + 1), [row("1", 1, 3)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_guide_with_the_ids_of_the_playlist_takes_over_from_a_removed_one() {
    let s = store();
    let (port, routes) = serve().await;
    set(
        &routes,
        "/l.m3u",
        200,
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"c0.de\",Das Erste\nhttp://tv.example/1.ts\n",
    );
    let by_name = guide(1, NOW - H, "old")
        .replace("c0.de", "17")
        .replace(">C0<", ">Das Erste<");
    set(&routes, "/old.xml", 200, &by_name);
    set(&routes, "/new.xml", 200, &guide(1, NOW - H, "new"));
    let t = add_tuner(&s, port, "/l.m3u");
    refresh_tuner(&s, t, &[], NOW).await.unwrap();
    let old = add_guide(&s, port, "/old.xml", None, 0, 1);
    refresh_guide_auto(&s, old, &[], NOW).await.unwrap();
    let guide_id = || s.channels().unwrap()[0].guide_id.clone();
    assert_eq!(guide_id().as_deref(), Some("17"), "found by its name");
    s.remove_guide(old).unwrap();
    assert_eq!(guide_id().as_deref(), Some("c0.de"));
    let new = add_guide(&s, port, "/new.xml", None, 0, 1);
    refresh_guide_auto(&s, new, &[], NOW).await.unwrap();
    assert_eq!(guide_id().as_deref(), Some("c0.de"));
}

/// An overlay network (Tailscale) counts as the own network since 0057: a tuner from before keeps its
/// channels there, one added later follows the rule, and nobody gets the rest of the own network.
#[test]
fn migration_0057_keeps_the_overlay_channels_of_a_tuner_from_before() {
    use engine_livetv::guard::Reach;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let add = |s: &Store, name: &str, source: &str| {
        let id = Id::from_bytes(rand_bytes());
        LiveTvStore::add_tuner(
            s,
            Tuner {
                id,
                name: name.into(),
                source: source.into(),
                allow_private: false,
                allow_overlay: false,
                refresh_minutes: 720,
                last_ok: None,
                last_error: None,
                channel_count: 0,
                preset: None,
            },
        )
        .unwrap();
        id
    };
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let before = add(&s, "Before", "https://tv.example.org/list.m3u");
    let built_in = add(&s, "Built in", "preset:somewhere");
    s.db().close();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE live_tuner DROP COLUMN allow_overlay; PRAGMA user_version = 56;",
        )
        .unwrap();
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let later = add(&s, "Later", "https://tv.example.org/other.m3u");
    let reach = |id| LiveTvStore::tuner(&s, id).unwrap().unwrap().reach();
    assert_eq!(reach(before), Reach::Overlay);
    assert_eq!(reach(built_in), Reach::Public);
    assert_eq!(reach(later), Reach::Public);
}
