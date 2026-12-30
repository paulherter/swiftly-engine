//! A channel as HLS over its whole life: a station that breaks off, one that changes its format,
//! a playlist as the source, and a viewer who just goes away.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_domain::Id;
use engine_livetv::feed::Upstream;
use engine_livetv::hub::{FeedHub, Mode, Way};
use engine_livetv::{Channel, Health, Tuner};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Ten seconds of a made channel.
fn made(args: &str) -> Vec<u8> {
    let a = format!(
        "-v error -f lavfi -i testsrc=duration=10:size=160x120:rate=25 -f lavfi -i sine=duration=10 -pix_fmt yuv420p -g 25 {args} -f mpegts pipe:1"
    );
    let out = Command::new("ffmpeg").args(a.split(' ')).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Each connection to `/live.ts` gets the next answer; `true` = then hold the line. Everything else
/// is served from `files`.
async fn station(
    answers: Vec<(Vec<u8>, bool)>,
    files: Vec<(&'static str, Vec<u8>)>,
) -> (u16, Arc<Mutex<usize>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let count = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&count);
    let mut answers = VecDeque::from(answers);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split(' ').nth(1).unwrap().to_owned();
            let (body, hold) = match files.iter().find(|(p, _)| *p == path) {
                Some((_, b)) => (b.clone(), false),
                None => {
                    *seen.lock().unwrap() += 1;
                    answers.pop_front().unwrap_or_default()
                }
            };
            tokio::spawn(async move {
                let h = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
                let _ = s.write_all(h.as_bytes()).await;
                let _ = s.write_all(&body).await;
                if hold {
                    let _ = s.read(&mut buf).await;
                }
            });
        }
    });
    (port, count)
}

fn upstream(port: u16, path: &str) -> Upstream {
    let id = Id::from_bytes([1; 16]);
    let channel = Channel {
        id,
        tuner: id,
        key: "k".into(),
        number: None,
        name: "n".into(),
        logo: None,
        group: None,
        url: format!("http://127.0.0.1:{port}{path}"),
        guide_id: None,
        geo_de: false,
        health: Health::Unknown,
        health_at: None,
    };
    let tuner = Tuner {
        id,
        name: "t".into(),
        source: format!("http://127.0.0.1:{port}/lineup.m3u"),
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 60,
        last_ok: None,
        last_error: None,
        channel_count: 1,
        preset: None,
    };
    Upstream::new(&channel, &tuner)
}

struct Watch {
    hub: FeedHub,
    root: PathBuf,
    up: Upstream,
    _tmp: tempfile::TempDir,
}

const CHANNEL: Id = Id::from_bytes([1; 16]);

impl Watch {
    fn new(up: Upstream, idle: Duration) -> Watch {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("livefeed");
        Watch {
            hub: FeedHub::with_idle("ffmpeg".into(), root.clone(), idle),
            root,
            up,
            _tmp: tmp,
        }
    }

    async fn open(&self) {
        let way = |_: &_, _| Ok(Way::Feed(Mode::Copy));
        let slot = || unreachable!("a copy needs no slot");
        self.hub
            .open(CHANNEL, self.up.clone(), "v", way, slot)
            .await
            .unwrap();
    }

    async fn playlist(&self) -> engine_domain::Result<String> {
        let slot = || unreachable!("a copy needs no slot");
        self.hub
            .playlist(
                CHANNEL,
                Mode::Copy,
                self.up.clone(),
                "v",
                slot,
                str::to_owned,
            )
            .await
    }

    /// Asks like a player until the playlist fits.
    async fn until(&self, fits: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        loop {
            let text = self.playlist().await.unwrap();
            if fits(&text) {
                return text;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "{text}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    fn codec_of(&self, segment: &str) -> String {
        let f = self.hub.file(CHANNEL, Mode::Copy, segment).unwrap();
        let out = Command::new("ffprobe")
            .args("-v error -show_streams -of json".split(' '))
            .arg(f)
            .output()
            .unwrap();
        // The list of streams itself: ffprobe before 9 prints each a second time under its program.
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let all = v["streams"].as_array().unwrap().iter();
        all.map(|s| format!("{}\n", s["codec_name"].as_str().unwrap()))
            .collect()
    }
}

fn segments(list: &str) -> Vec<&str> {
    list.lines().filter(|l| !l.starts_with('#')).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_station_that_breaks_off_goes_on_behind_a_discontinuity() {
    let ts = made("-c:v libx264 -c:a ac3");
    let (port, count) = station(vec![(ts.clone(), false), (ts, true)], vec![]).await;
    let w = Watch::new(upstream(port, "/live.ts"), Duration::from_secs(30));
    w.open().await;
    let before = w.playlist().await.unwrap();
    let list = w.until(|t| t.contains("#EXT-X-DISCONTINUITY\n")).await;
    assert_eq!(*count.lock().unwrap(), 2, "connected again once");
    assert!(!list.contains("ENDLIST"));
    let (old, new) = (segments(&before), segments(&list));
    assert!(new.starts_with(&old), "nothing the player knows is renamed");
    let tail = list.split("#EXT-X-DISCONTINUITY\n").nth(1).unwrap();
    assert_eq!(w.codec_of(segments(tail)[0]), "h264\naac\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_format_in_the_running_stream_starts_a_new_reader() {
    // From AC3 to MP2 without a break in the connection, as between two shows.
    let mut ts = made("-c:v libx264 -c:a ac3");
    ts.extend(made("-c:v libx264 -c:a mp2"));
    let (port, count) = station(vec![(ts, true)], vec![]).await;
    let w = Watch::new(upstream(port, "/live.ts"), Duration::from_secs(30));
    w.open().await;
    let list = w.until(|t| t.contains("#EXT-X-DISCONTINUITY\n")).await;
    let tail = list.split("#EXT-X-DISCONTINUITY\n").nth(1).unwrap();
    assert_eq!(w.codec_of(segments(tail)[0]), "h264\naac\n");
    assert_eq!(*count.lock().unwrap(), 1, "the same connection");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_is_followed_and_a_silent_station_has_an_end() {
    let list = b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\na.ts\n".to_vec();
    let seg = made("-c:v libx264 -c:a ac3");
    let (port, _) = station(vec![], vec![("/x.m3u8", list), ("/a.ts", seg)]).await;
    let w = Watch::new(upstream(port, "/x.m3u8"), Duration::from_secs(30));
    w.open().await;
    let text = w.playlist().await.unwrap();
    assert_eq!(w.codec_of(segments(&text)[0]), "h264\naac\n");

    // Nothing but empty answers: an error in time, never a player that waits for ever.
    let (port, _) = station(vec![], vec![]).await;
    let w = Watch::new(upstream(port, "/live.ts"), Duration::from_secs(30));
    let start = Instant::now();
    assert!(w.playlist().await.is_err());
    assert!(start.elapsed() < Duration::from_secs(20));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_who_just_goes_away_leaves_nothing_behind() {
    let ts = made("-c:v libx264 -c:a ac3");
    let (port, count) = station(vec![(ts.clone(), true), (ts, true)], vec![]).await;
    let w = Watch::new(upstream(port, "/live.ts"), Duration::from_secs(2));
    w.open().await;
    let first = w.playlist().await.unwrap();
    // As long as somebody asks, it runs.
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(600)).await;
        w.playlist().await.unwrap();
    }
    assert_eq!(*count.lock().unwrap(), 1);
    let start = Instant::now();
    while w.hub.running() > 0 || std::fs::read_dir(&w.root).unwrap().next().is_some() {
        assert!(start.elapsed() < Duration::from_secs(10), "still there");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Back after a long pause: it plays again, with numbers the player has not seen.
    let again = w.playlist().await.unwrap();
    assert_eq!(*count.lock().unwrap(), 2);
    let number = |t: &str| {
        segments(t)[0]
            .trim_matches(|c: char| !c.is_ascii_digit())
            .to_owned()
    };
    assert!(number(&again) > number(&first));
}
