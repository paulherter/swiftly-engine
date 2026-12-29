//! Swiftly Wish search: "you just search for something and always find the right thing". A fixed list of
//! queries (German and English titles, years, anime, a series and a film with one name, typos,
//! remakes) with the TMDB id that must come first. TMDB's answers are recorded once into
//! `tests/fixtures/search/tmdb.json` (trimmed to the fields the ranking reads), so this test needs no
//! key and no network.
//!
//! Record again after the calls the search makes change, or to refresh the answers (needs a TMDB key file,
//! never printed):
//!   `SEARCH_RECORD=1 SWIFTLY_TMDB_KEY_FILE=<file> cargo test -p engine-meta --test it search_quality::record -- --ignored`
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use engine_meta::TmdbClient;
use serde_json::{Value, json};
use swiftly_net::redact::Secret;
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/search/tmdb.json"
);

/// (query, language, id that must be first, kind, ids that must also be in the first five)
type Case = (
    &'static str,
    &'static str,
    i64,
    &'static str,
    &'static [i64],
);

const CASES: &[Case] = &[
    // English titles, with and without the article
    ("The Matrix", "en-US", 603, "movie", &[604]),
    ("Matrix", "en-US", 603, "movie", &[]),
    ("Toy Story 3", "en-US", 10193, "movie", &[]),
    (
        "Mission Impossible Dead Reckoning",
        "en-US",
        575264,
        "movie",
        &[],
    ),
    ("Wonder Woman 1984", "en-US", 464052, "movie", &[]),
    ("Blade Runner 2049", "en-US", 335984, "movie", &[]),
    // German titles (the language of a German server)
    ("Der Pate", "de-DE", 238, "movie", &[240]),
    ("Die Verurteilten", "de-DE", 278, "movie", &[]),
    (
        "Der Herr der Ringe Die Gefährten",
        "de-DE",
        120,
        "movie",
        &[],
    ),
    ("Haus des Geldes", "de-DE", 71446, "tv", &[]),
    (
        "Harry Potter und der Stein der Weisen",
        "de-DE",
        671,
        "movie",
        &[],
    ),
    ("Chihiros Reise ins Zauberland", "de-DE", 129, "movie", &[]),
    ("Amelie", "de-DE", 194, "movie", &[]),
    // The year decides between remakes and reboots
    ("Dune", "en-US", 438631, "movie", &[841]),
    ("Dune 2021", "en-US", 438631, "movie", &[]),
    ("Dune 1984", "en-US", 841, "movie", &[]),
    ("Joker 2019", "en-US", 475557, "movie", &[]),
    ("Scarface 1983", "en-US", 111, "movie", &[]),
    ("The Thing 1982", "en-US", 1091, "movie", &[]),
    ("Total Recall 2012", "en-US", 64635, "movie", &[]),
    ("Total Recall 1990", "en-US", 861, "movie", &[]),
    ("Doctor Who 2005", "en-US", 57243, "tv", &[]),
    // A series and a film with one name: the better known one first, the other close behind
    ("Dark", "de-DE", 70523, "tv", &[]),
    ("Fargo", "en-US", 60622, "tv", &[275]),
    ("Das Boot", "de-DE", 83936, "tv", &[387]),
    ("The Office", "en-US", 2316, "tv", &[2996]),
    ("Shogun", "en-US", 126308, "tv", &[]),
    ("Chernobyl", "en-US", 87108, "tv", &[]),
    ("Avatar", "en-US", 19995, "movie", &[]),
    (
        "Avatar The Last Airbender 2005",
        "en-US",
        246,
        "tv",
        &[82452],
    ),
    (
        "Avatar The Last Airbender 2024",
        "en-US",
        82452,
        "tv",
        &[246],
    ),
    // Anime, also under the Japanese name
    ("One Piece", "en-US", 37854, "tv", &[111110]),
    ("Naruto", "en-US", 46260, "tv", &[]),
    ("Attack on Titan", "en-US", 1429, "tv", &[]),
    ("Shingeki no Kyojin", "en-US", 1429, "tv", &[]),
    ("Demon Slayer", "en-US", 85937, "tv", &[]),
    ("Sen to Chihiro", "en-US", 129, "movie", &[]),
    // Typos
    ("Gladiater", "en-US", 98, "movie", &[]),
    ("Brekaing Bad", "en-US", 1396, "tv", &[]),
    ("Shawshenk Redemption", "en-US", 278, "movie", &[]),
    ("Interstelar", "en-US", 157336, "movie", &[]),
    ("Jurasic Park", "en-US", 329, "movie", &[]),
    ("Stranger Thngs", "en-US", 66732, "tv", &[]),
];

type Recorded = BTreeMap<String, Value>;

/// `search/multi?include_adult=false&language=en-US&page=1&query=Dune`: the call without the key.
fn key_of(url: &swiftly_net::Url) -> String {
    let mut q: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != "api_key")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    q.sort();
    let q: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{}?{}", url.path().trim_start_matches("/3/"), q.join("&"))
}

/// Only what the ranking and the cards read, so the fixture stays small.
fn trim(body: &Value) -> Value {
    const KEEP: [&str; 11] = [
        "id",
        "media_type",
        "title",
        "name",
        "original_title",
        "original_name",
        "popularity",
        "release_date",
        "first_air_date",
        "poster_path",
        "vote_average",
    ];
    let results: Vec<Value> = body
        .get("results")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|e| {
                    let o: serde_json::Map<String, Value> = KEEP
                        .iter()
                        .filter_map(|k| e.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                        .collect();
                    Value::Object(o)
                })
                .collect()
        })
        .unwrap_or_default();
    json!({"page": body.get("page"), "total_pages": body.get("total_pages"), "total_results": body.get("total_results"), "results": results})
}

#[derive(Clone)]
struct Replay(Arc<Recorded>);

impl HttpTransport for Replay {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let k = key_of(&r.url);
        let body = self.0.get(&k).unwrap_or_else(|| {
            panic!("the fixture has no answer for `{k}`: the search makes a call that was not recorded, record again (see the top of this file)")
        });
        Ok(HttpResponse::new(200, body.to_string()))
    }
}

/// Asks the real TMDB through `curl` (the key goes over stdin, not the command line) and remembers the answer.
#[derive(Clone)]
struct Record {
    token: Arc<String>,
    seen: Arc<Mutex<Recorded>>,
}

impl HttpTransport for Record {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let mut cfg = format!("url = \"{}\"\nsilent\nfail\nmax-time = 30\n", r.url);
        if r.header("Authorization").is_some() {
            cfg.push_str(&format!(
                "header = \"Authorization: Bearer {}\"\n",
                self.token
            ));
        }
        let mut child = std::process::Command::new("curl")
            .args(["-K", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|_| ErrorKind::Network { code: -1 })?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(cfg.as_bytes())
            .unwrap();
        let out = child
            .wait_with_output()
            .map_err(|_| ErrorKind::Network { code: -1 })?;
        if !out.status.success() {
            return Ok(HttpResponse::new(404, "{}"));
        }
        let body: Value =
            serde_json::from_slice(&out.stdout).map_err(|_| ErrorKind::Decoding("json".into()))?;
        self.seen
            .lock()
            .unwrap()
            .insert(key_of(&r.url), trim(&body));
        Ok(HttpResponse::new(200, out.stdout))
    }
}

fn client<T: HttpTransport>(t: T, language: &str) -> TmdbClient<T> {
    let country = language.split('-').nth(1).unwrap_or("US");
    TmdbClient::with_rate(t, Secret::new("eyJtest.key.0"), language, country, 1000)
}

fn replay() -> Replay {
    let text = std::fs::read_to_string(FIXTURE)
        .expect("tests/fixtures/search/tmdb.json (record it, see the top of this file)");
    Replay(Arc::new(serde_json::from_str(&text).unwrap()))
}

fn ids(results: &Value) -> Vec<(String, i64)> {
    results["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["media_type"].as_str().unwrap_or("?").to_owned(),
                e["id"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_right_title_comes_first() {
    let t = replay();
    let mut wrong = Vec::new();
    for (q, lang, want, kind, near) in CASES {
        let r = client(t.clone(), lang).search_ranked(q, 1).await.unwrap();
        let got = ids(&r);
        let top5: Vec<i64> = got.iter().take(5).map(|(_, i)| *i).collect();
        let first_ok = got.first().is_some_and(|(k, i)| i == want && k == kind);
        let near_ok = near.iter().all(|n| top5.contains(n));
        if !(first_ok && near_ok) {
            wrong.push(format!("{q:?} ({lang}): wanted {kind} {want} first and {near:?} in the first five, got {:?}", &got[..got.len().min(5)]));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} searches wrong:\n{}",
        wrong.len(),
        CASES.len(),
        wrong.join("\n")
    );
}

#[tokio::test]
async fn the_cards_a_user_sees_start_with_the_same_title() {
    // The Swiftly Wish search (cards) and the Seerr-compatible one (raw list) share one ranking.
    let t = replay();
    for (q, lang, want, kind, _) in CASES {
        let cards = client(t.clone(), lang).discover_search(q, 1).await.unwrap();
        let first = cards.first().unwrap_or_else(|| panic!("{q:?}: no cards"));
        assert_eq!(
            (first.tmdb_id, first.kind.as_str()),
            (*want, *kind),
            "{q:?}"
        );
    }
}

/// Plain TMDB order as Seerr serves it (`search/multi`, nothing else), for the comparison in the report:
/// how many of the same searches would find the right title first.
#[tokio::test]
async fn plain_tmdb_order_finds_fewer_of_them() {
    let t = replay();
    let (mut seerr, mut ours) = (0, 0);
    for (q, lang, want, kind, _) in CASES {
        let c = client(t.clone(), lang);
        let key = format!("search/multi?include_adult=false&language={lang}&page=1&query={q}");
        let plain = t.0.get(&key).and_then(|raw| {
            ids(raw)
                .into_iter()
                .find(|(k, _)| k == "movie" || k == "tv")
        });
        let theirs = plain.as_ref().is_some_and(|(k, i)| i == want && k == kind);
        let mine = ids(&c.search_ranked(q, 1).await.unwrap())
            .first()
            .is_some_and(|(k, i)| i == want && k == kind);
        seerr += usize::from(theirs);
        ours += usize::from(mine);
        eprintln!(
            "{:<40} Seerr order {:<5} Swiftly Wish {:<5} (first by Seerr: {:?})",
            q,
            if theirs { "PASS" } else { "FAIL" },
            if mine { "PASS" } else { "FAIL" },
            plain
        );
    }
    eprintln!(
        "first place right: plain TMDB order (Seerr) {seerr} of {n}, Swiftly Wish {ours} of {n}",
        n = CASES.len()
    );
    assert!(
        ours >= seerr,
        "the ranking must never find fewer than the plain order"
    );
}

#[tokio::test]
#[ignore = "records TMDB answers: needs SEARCH_RECORD=1 and SWIFTLY_TMDB_KEY_FILE"]
async fn record() {
    assert_eq!(std::env::var("SEARCH_RECORD").as_deref(), Ok("1"));
    let file = std::env::var("SWIFTLY_TMDB_KEY_FILE").expect("SWIFTLY_TMDB_KEY_FILE");
    let token = std::fs::read_to_string(file).unwrap().trim().to_owned();
    assert!(
        engine_meta::is_v4_token(&token),
        "the recorder needs a v4 read token"
    );
    let rec = Record {
        token: Arc::new(token),
        seen: Arc::default(),
    };
    for (q, lang, ..) in CASES {
        let _ = client(rec.clone(), lang).search_ranked(q, 1).await;
        // The plain Seerr call, kept for the comparison test.
        let c = client(rec.clone(), lang);
        let _ = c
            .raw_json(
                "search/multi",
                &[("query", q), ("page", "1"), ("include_adult", "false")],
            )
            .await;
    }
    let seen = rec.seen.lock().unwrap();
    let mut text = String::from("{\n");
    let n = seen.len();
    for (i, (k, v)) in seen.iter().enumerate() {
        text.push_str(&format!(
            "{}: {}{}\n",
            serde_json::to_string(k).unwrap(),
            v,
            if i + 1 < n { "," } else { "" }
        ));
    }
    text.push_str("}\n");
    std::fs::create_dir_all(std::path::Path::new(FIXTURE).parent().unwrap()).unwrap();
    std::fs::write(FIXTURE, text).unwrap();
    eprintln!("recorded {n} TMDB answers into {FIXTURE}");
}
