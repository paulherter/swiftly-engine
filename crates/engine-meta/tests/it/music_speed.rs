//! How long somebody waits for music from outside, measured against made sources on 127.0.0.1 that are
//! as slow as the real ones: MusicBrainz takes 400 ms, allows one request a second and sheds every
//! third search, ListenBrainz takes 150 ms. Real time, so only by hand:
//! `cargo nextest run -p engine-meta --run-ignored only --no-capture music_speed`
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_domain::EngineError;
use engine_domain::music_requests::{MusicCatalog, SongCatalog};
use engine_meta::{ArtistPictures, MusicBrainzClient, MusicSearch, Songs};
use serde_json::{Value, json};
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn id(n: u32) -> String {
    format!("{n:08x}-1111-4111-8111-111111111111")
}

/// The fixed hosts, all played by the one address of this test.
#[derive(Clone)]
struct Local(SocketAddr);

impl HttpTransport for Local {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let gone = |_| ErrorKind::Network { code: -1004 };
        let mut s = TcpStream::connect(self.0).await.map_err(gone)?;
        let body = r.body.clone().unwrap_or_default();
        let head = format!(
            "{:?} {}?{} HTTP/1.1\r\nhost: {}\r\ncontent-length: {}\r\n\r\n",
            r.method,
            r.url.path(),
            r.url.query().unwrap_or_default(),
            r.url.host_str().unwrap_or_default(),
            body.len()
        );
        s.write_all(head.as_bytes()).await.map_err(gone)?;
        s.write_all(&body).await.map_err(gone)?;
        let mut all = Vec::new();
        s.read_to_end(&mut all).await.map_err(gone)?;
        let cut = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..cut]).into_owned();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let headers = head.lines().skip(1).filter_map(|l| {
            let (k, v) = l.split_once(": ")?;
            Some((k.to_owned(), v.to_owned()))
        });
        Ok(HttpResponse {
            status,
            headers: headers.collect(),
            body: all[cut + 4..].to_vec(),
            url: None,
        })
    }
}

#[derive(Default)]
struct Seen {
    last: Option<Instant>,
    searches: u32,
    shed: u32,
    too_fast: u32,
    asked: u32,
}

const WORDS: [&str; 5] = ["pola", "glut", "fjord", "kiel", "leise"];
const ALBUMS: u32 = 320;

fn recordings(from: u32, all: u32) -> Value {
    let list: Vec<_> = (from..all.min(from + 100))
        .map(|n| {
            json!({"id": id(5000 + n), "title": format!("Song {n}"), "length": 180_000, "score": 100,
                "artist-credit": [{"name": "Pola", "artist": {"id": id(9), "name": "Pola"}}],
                "releases": [{"status": "Official", "title": format!("Song {n}"), "date": "2020-01-01",
                    "release-group": {"id": id(7000 + n), "title": format!("Song {n}"), "primary-type": "Single"}}]})
        })
        .collect();
    json!({"count": all, "recordings": list})
}

fn groups(from: u32, all: u32) -> Value {
    let list: Vec<_> = (from..all.min(from + 100))
        .map(|n| {
            json!({"id": id(7000 + n), "title": format!("Album {n}"), "primary-type": "Album",
                "artist-credit": [{"name": "Pola", "artist": {"id": id(9), "name": "Pola"}}]})
        })
        .collect();
    json!({"release-group-count": all, "release-groups": list})
}

async fn answer(mut s: TcpStream, seen: Arc<Mutex<Seen>>) -> Option<()> {
    let mut buf = vec![0; 256 * 1024];
    let mut n = 0;
    loop {
        n += s.read(&mut buf[n..]).await.ok().filter(|r| *r > 0)?;
        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
        let Some(cut) = head.find("\r\n\r\n") else {
            continue;
        };
        let long = head
            .split("content-length: ")
            .nth(1)?
            .split("\r\n")
            .next()?
            .parse::<usize>()
            .ok()?;
        if n >= cut + 4 + long {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
    let line = head.lines().next()?.to_owned();
    let offset = line
        .split("offset=")
        .nth(1)
        .and_then(|o| o.split(['&', ' ']).next()?.parse().ok())
        .unwrap_or(0);
    let (mut status, mut takes, mut body) = (200, 150, json!([]));
    if head.contains("host: musicbrainz.org") {
        takes = 400;
        let search = line.contains("query=");
        {
            let mut m = seen.lock().unwrap();
            m.asked += 1;
            m.searches += u32::from(search);
            if m.last
                .is_some_and(|l| l.elapsed() < Duration::from_millis(900))
            {
                m.too_fast += 1;
                status = 503;
            } else if search && m.searches.is_multiple_of(3) {
                m.shed += 1;
                status = 503;
            }
            m.last = Some(Instant::now());
        }
        // A search finds something with the word in it.
        let word = WORDS.iter().find(|w| line.contains(**w)).copied();
        body = if line.contains("/ws/2/recording") {
            recordings(offset, 150)
        } else if line.contains("/ws/2/release-group") {
            groups(offset, if search { 8 } else { ALBUMS })
        } else if line.contains("/ws/2/artist?") {
            json!({"artists": [{"id": id(9), "name": "Pola", "score": 100}]})
        } else {
            json!({"id": id(9), "name": "Pola", "relations": []})
        };
        if let Some(word) = word {
            let said = body.to_string().replace("Pola", word);
            body = serde_json::from_str(&said).unwrap();
        }
    } else if line.contains("/1/popularity/recording") {
        body = (0..150)
            .map(|n| json!({"recording_mbid": id(5000 + n), "total_listen_count": 1000 - n}))
            .collect();
    } else if line.contains("/1/stats/sitewide") {
        body = json!({"payload": {"recordings": []}});
    }
    tokio::time::sleep(Duration::from_millis(takes)).await;
    let body = if status == 200 {
        body.to_string()
    } else {
        String::new()
    };
    let more = if status == 503 {
        "retry-after: 1\r\n"
    } else {
        ""
    };
    let out = format!("HTTP/1.1 {status} X\r\n{more}x: y\r\n\r\n{body}");
    s.write_all(out.as_bytes()).await.ok()
}

async fn sources() -> (Local, Arc<Mutex<Seen>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let seen = Arc::<Mutex<Seen>>::default();
    let s = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((c, _)) = l.accept().await {
            tokio::spawn(answer(c, Arc::clone(&s)));
        }
    });
    (Local(at), seen)
}

/// What a page waits for: `None` when it would never come.
type Took = Option<u128>;

/// Asks again when the answer says when, as the page does.
async fn until<T>(
    from: Instant,
    most: u32,
    ask: impl AsyncFn() -> Result<T, EngineError>,
) -> Option<(T, u128)> {
    for _ in 0..most {
        match ask().await {
            Ok(v) => return Some((v, from.elapsed().as_millis())),
            Err(EngineError::Busy { retry_after }) => {
                tokio::time::sleep(retry_after.max(Duration::from_secs(1))).await;
            }
            Err(_) => return None,
        }
    }
    None
}

/// (first albums, all albums, first songs, all songs) of an artist page with the pictures of eight
/// others on it.
async fn page(t: &Local, dir: &Path) -> (Took, Took, Took, Took) {
    let mb = || MusicBrainzClient::new(t.clone());
    let cat = MusicSearch::new(mb()).with_shelf(dir.join("discographies"));
    let songs = Songs::new(t.clone(), dir.join("songs"));
    let pics = Arc::new(ArtistPictures::new(t.clone(), dir.join("pictures")));
    for n in 0..8 {
        let pics = Arc::clone(&pics);
        tokio::spawn(async move { pics.picture(&id(100 + n)).await.map(|_| ()) });
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
    let from = Instant::now();
    let albums = async {
        let (mut first, who) = (None, id(9));
        for _ in 0..40 {
            let (a, at) = until(from, 5, async || cat.artist_so_far(&who).await).await?;
            let a = a.unwrap();
            first.get_or_insert(at);
            if a.whole {
                return Some((first, at));
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Some((first, u128::MAX))
    };
    let who = id(9);
    let first = until(from, 9, async || songs.popular_so_far(&who).await);
    let heard = until(from, 9, async || songs.popular(&who).await);
    let (albums, first, heard) = tokio::join!(albums, first, heard);
    (
        albums.and_then(|a| a.0),
        albums.map(|a| a.1).filter(|a| *a < u128::MAX),
        first.filter(|h| !h.0.songs.is_empty()).map(|h| h.1),
        heard.filter(|h| !h.0.is_empty()).map(|h| h.1),
    )
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures in real time"]
async fn music_speed() {
    let (t, seen) = sources().await;
    for round in 1..=3 {
        let dir = tempfile::tempdir().unwrap();
        let cold = page(&t, dir.path()).await;
        println!(
            "round {round} cold artist (first albums, all albums, first songs, all songs) ms: {cold:?}"
        );
        let warm = page(&t, dir.path()).await;
        println!("round {round} warm artist after a restart ms: {warm:?}");
        tokio::time::sleep(Duration::from_secs(9)).await;
    }
    let songs = [
        "song 7 pola",
        "song 12 glut",
        "kiel - song 33",
        "song 4 leise",
    ];
    for word in WORDS.into_iter().chain(songs) {
        let dir = tempfile::tempdir().unwrap();
        let cat = MusicSearch::new(MusicBrainzClient::new(t.clone()));
        let songs = Songs::new(t.clone(), dir.path().to_path_buf());
        let from = Instant::now();
        let (first, a, b) = tokio::join!(
            until(from, 5, async || cat.search_so_far(word).await),
            until(from, 5, async || cat.search(word).await),
            until(from, 5, async || songs.find(word).await),
        );
        let (first, a, b) = (first.map(|f| f.1), a.map(|a| a.1), b.map(|b| b.1));
        println!(
            "search {word:14} (first half, artists and albums, songs) ms: {first:?} {a:?} {b:?}"
        );
    }
    let s = seen.lock().unwrap();
    println!(
        "MusicBrainz: {} asked, {} searches shed, {} too fast",
        s.asked, s.shed, s.too_fast
    );
}
