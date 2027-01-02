//! What people type and the song they mean, measured against real answers of the sources: asked once on
//! 01.01.2027, cut down to what is read of them, and played back here. Nothing goes out.
//! `SONG_LIST_LOG=1 cargo nextest run -p engine-meta --no-capture song_search_list` shows every line.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use engine_domain::music_requests::{OutSong, SongCatalog, song_key};
use engine_meta::Songs;
use serde_json::{Value, json};
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport};

const LIST: &str = include_str!("../fixtures/song-search/queries.txt");
const ANSWERS: &[u8] = include_bytes!("../fixtures/song-search/answers.json.gz");

fn answers() -> &'static Value {
    static A: OnceLock<Value> = OnceLock::new();
    A.get_or_init(|| {
        let mut all = Vec::new();
        flate2::read::GzDecoder::new(ANSWERS)
            .read_to_end(&mut all)
            .unwrap();
        serde_json::from_slice(&all).unwrap()
    })
}

/// Which source is out of order.
#[derive(Clone, Copy, PartialEq)]
enum Broken {
    Nothing,
    /// MusicBrainz sheds everything.
    Shed,
    /// The search of ListenBrainz does not answer at all.
    Labs,
    /// No source answers.
    All,
}

#[derive(Clone)]
struct Replay {
    broken: Broken,
    /// Questions nobody has recorded.
    missing: Arc<Mutex<BTreeSet<String>>>,
    used: Arc<Mutex<BTreeSet<String>>>,
}

fn said(status: u16, v: &Value) -> Result<HttpResponse, ErrorKind> {
    let mut r = HttpResponse::new(status, v.to_string());
    if status == 503 {
        r.headers.push(("retry-after".into(), "1".into()));
    }
    Ok(r)
}

impl Replay {
    fn new(broken: Broken) -> Self {
        Replay {
            broken,
            missing: Arc::default(),
            used: Arc::default(),
        }
    }

    fn ask(&self, key: String) -> Result<HttpResponse, ErrorKind> {
        match answers()["asked"].get(&key) {
            Some(v) => {
                self.used.lock().unwrap().insert(key);
                said(200, v)
            }
            None => {
                self.missing.lock().unwrap().insert(key);
                said(503, &json!({}))
            }
        }
    }
}

impl HttpTransport for Replay {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let gone = Err(ErrorKind::Network { code: -1004 });
        if self.broken == Broken::All {
            return gone;
        }
        // About what the sources took on that day.
        let took = match r.url.host_str().unwrap() {
            "musicbrainz.org" if self.broken == Broken::Shed => 100,
            "musicbrainz.org" => 900,
            _ => 250,
        };
        tokio::time::sleep(Duration::from_millis(took)).await;
        let pairs: HashMap<String, String> = r.url.query_pairs().into_owned().collect();
        let body: Value = serde_json::from_slice(r.body.as_deref().unwrap_or(b"null")).unwrap();
        let ids = || {
            let l = body["recording_mbids"].as_array().unwrap();
            l.iter().map(|i| i.as_str().unwrap().to_owned())
        };
        match (r.url.host_str().unwrap(), r.url.path()) {
            ("musicbrainz.org", _) if self.broken == Broken::Shed => said(503, &json!({})),
            ("musicbrainz.org", "/ws/2/recording") => {
                let wide = if pairs.contains_key("dismax") {
                    "|dismax"
                } else {
                    ""
                };
                self.ask(format!("mb:{}{wide}", pairs["query"]))
            }
            ("labs.api.listenbrainz.org", _) if self.broken == Broken::Labs => gone,
            ("labs.api.listenbrainz.org", "/recording-search/json") => {
                self.ask(format!("labs:{}", body[0]["query"].as_str().unwrap()))
            }
            ("api.listenbrainz.org", "/1/popularity/recording") => {
                let heard = &answers()["heard"];
                let line =
                    |i: String| json!({"recording_mbid": i, "total_listen_count": heard[&i][0]});
                said(200, &Value::Array(ids().map(line).collect()))
            }
            ("api.listenbrainz.org", "/1/metadata/recording/") => {
                let facts = &answers()["facts"];
                let known = ids().filter_map(|i| Some((i.clone(), facts.get(&i)?.clone())));
                said(200, &Value::Object(known.collect()))
            }
            _ => gone,
        }
    }
}

struct Wanted {
    typed: &'static str,
    who: Vec<&'static str>,
    title: Vec<&'static str>,
}

fn list() -> Vec<Wanted> {
    let many = |s: &'static str| s.split(';').map(str::trim).collect::<Vec<_>>();
    LIST.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut p = l.split(" | ");
            Wanted {
                typed: p.next().unwrap(),
                who: many(p.next().unwrap()),
                title: many(p.next().unwrap()),
            }
        })
        .collect()
}

impl Wanted {
    /// The song itself by the people who are meant; another version of it does not count.
    fn is(&self, s: &OutSong) -> bool {
        let plain = |t: &str| t.replace(['‐', '’'], "-").to_lowercase();
        let named = |w: &&str| s.artists.iter().any(|a| plain(&a.name).contains(&plain(w)));
        let titled = |t: &&str| song_key(t) == song_key(&s.title);
        self.who.iter().any(named) && self.title.iter().any(titled)
    }
}

/// What became of the list with one source out of order, asked one after the other as people do.
#[derive(Debug, Default)]
struct Tally {
    first: usize,
    three: usize,
    /// "Nothing found", and an error instead.
    nothing: usize,
    failed: usize,
    /// How long until something stood there, the longest and the middle one.
    longest: Duration,
    middle: Duration,
}

async fn measured(broken: Broken) -> Tally {
    let log = std::env::var_os("SONG_LIST_LOG").is_some();
    let net = Replay::new(broken);
    let mut all = Tally::default();
    let mut times = Vec::new();
    for w in list() {
        let dir = tempfile::tempdir().unwrap();
        // One question a second to MusicBrainz, as outside.
        let songs = Songs::with_rate(net.clone(), dir.path().to_path_buf(), 1);
        let from = tokio::time::Instant::now();
        let soon = songs.find_so_far(w.typed).await;
        times.push(from.elapsed());
        if let Ok(soon) = &soon {
            assert!(
                soon.whole || !soon.songs.is_empty(),
                "{}: nothing, and not the end",
                w.typed
            );
        }
        let got = match songs.find(w.typed).await {
            Ok(l) => l,
            Err(_) => {
                all.failed += 1;
                continue;
            }
        };
        let at = got.iter().position(|s| w.is(s));
        all.first += usize::from(at == Some(0));
        all.three += usize::from(at.is_some_and(|n| n < 3));
        all.nothing += usize::from(got.is_empty());
        if log && at != Some(0) {
            let all: Vec<String> = got
                .iter()
                .take(4)
                .map(|s| {
                    format!(
                        "{} ({})",
                        s.title,
                        s.artists.first().map_or("", |a| &a.name)
                    )
                })
                .collect();
            let at = at.map_or("-".into(), |n| (n + 1).to_string());
            println!("{at:>4}  {}: {}", w.typed, all.join(" / "));
        }
    }
    times.sort_unstable();
    (all.longest, all.middle) = (times[times.len() - 1], times[times.len() / 2]);
    if log {
        println!("first: {all:?}");
        for m in net.missing.lock().unwrap().iter() {
            println!("MISSING {m}");
        }
        if let Some(f) = std::env::var_os("SONG_LIST_USED") {
            let used: Vec<String> = net.used.lock().unwrap().iter().cloned().collect();
            std::fs::write(f, used.join("\n")).unwrap();
        }
    }
    all
}

/// Before the search was changed on 01.01.2027 the same answers gave 24 first and 26 among the first three.
#[tokio::test(start_paused = true)]
async fn what_people_mean_stands_first() {
    let all = measured(Broken::Nothing).await;
    assert!(all.first >= 51 && all.three >= 53, "{all:?}");
    assert_eq!((all.nothing, all.failed), (0, 0), "{all:?}");
    assert!(all.longest < Duration::from_millis(2500), "{all:?}");
    assert!(all.middle <= Duration::from_secs(1), "{all:?}");
}

#[tokio::test(start_paused = true)]
async fn without_musicbrainz_most_songs_are_found_and_nothing_is_never_claimed() {
    let all = measured(Broken::Shed).await;
    assert!(all.first >= 35 && all.three >= 36, "{all:?}");
    assert_eq!(all.nothing, 0, "{all:?}");
}

#[tokio::test(start_paused = true)]
async fn without_the_search_of_listenbrainz_musicbrainz_is_enough() {
    let all = measured(Broken::Labs).await;
    assert!(all.first >= 49 && all.three >= 51, "{all:?}");
    assert_eq!((all.nothing, all.failed), (0, 0), "{all:?}");
}

#[tokio::test(start_paused = true)]
async fn without_any_source_it_is_an_error_and_not_nothing() {
    let all = measured(Broken::All).await;
    assert_eq!(all.failed, list().len(), "{all:?}");
}
