//! The client contract (`docs/CLIENT-CONTRACT.md`) is what Swiftly Player and Swiftly Music are
//! built against. Two guards keep it from drifting away from the router: every `METHOD /path` the
//! doc names must exist in the route table with that method, and the field names of the key
//! examples must appear in a real answer of the seeded test app.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::common::{World, get, world};
use crate::music_api::add_music;

const DOC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/CLIENT-CONTRACT.md"
));

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// Doc lines outside fenced code blocks, with their 1-based line number.
fn prose() -> Vec<(usize, &'static str)> {
    let mut fenced = false;
    DOC.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            if l.trim_start().starts_with("```") {
                fenced = !fenced;
                return None;
            }
            (!fenced).then_some((i + 1, l))
        })
        .collect()
}

/// Inline code spans (between single backticks) of a line.
fn spans(line: &str) -> impl Iterator<Item = &str> {
    line.split('`').skip(1).step_by(2)
}

/// `(methods, path, line)` for every span that reads `METHOD /path` or `GET\|PUT /path`.
/// Jellyfin routes (`/Users/...`, PascalCase) live outside the Swiftly table and are skipped.
fn doc_routes() -> Vec<(Vec<String>, String, usize)> {
    let mut out = Vec::new();
    for (no, line) in prose() {
        for span in spans(line) {
            let Some(space) = span.find(' ') else {
                continue;
            };
            let (head, rest) = span.split_at(space);
            let methods: Vec<String> = head
                .split(['|', '\\'])
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
                .collect();
            if methods.is_empty() || !methods.iter().all(|m| METHODS.contains(&m.as_str())) {
                continue;
            }
            let rest = rest.trim_start();
            if !rest.starts_with('/') {
                continue;
            }
            let path: String = rest
                .chars()
                .take_while(|c| !matches!(c, '?' | ' ' | ')' | ','))
                .collect();
            // The doc spells a few routes out from the server root.
            let path = path
                .strip_prefix("/swiftly/v1")
                .map(str::to_owned)
                .unwrap_or(path);
            let jellyfin = path[1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase());
            if !jellyfin {
                out.push((methods, path, no));
            }
        }
    }
    out
}

/// Axum-style match of a doc path against a table path: `{x}` is one segment, `{*rest}` the tail;
/// a doc segment `*` stands for "anything below".
pub(crate) fn path_matches(table: &str, doc: &str) -> bool {
    let t: Vec<&str> = table.split('/').skip(1).collect();
    let d: Vec<&str> = doc.split('/').skip(1).collect();
    for (i, ts) in t.iter().enumerate() {
        if ts.starts_with("{*") {
            return d.len() > i;
        }
        let Some(ds) = d.get(i) else { return false };
        let wild = (ts.starts_with('{') && ts.ends_with('}')) || *ds == "*";
        if !wild && ts != ds {
            return false;
        }
    }
    t.len() == d.len()
}

#[test]
fn every_route_in_the_contract_exists_in_the_router_with_its_method() {
    let table = engine_api_swiftly::route_table();
    let routes = doc_routes();
    assert!(
        routes.len() >= 60,
        "the doc parser found only {} routes; did the doc format change?",
        routes.len()
    );
    let mut missing = Vec::new();
    for (methods, path, line) in &routes {
        for m in methods {
            let hit = table
                .iter()
                .any(|(p, ms)| path_matches(p, path) && ms.contains(&m.as_str()));
            if !hit {
                missing.push(format!("line {line}: {m} {path}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "routes named in docs/CLIENT-CONTRACT.md that the router does not serve:\n{}",
        missing.join("\n")
    );
}

/// A field of a doc example: `optional` when the example shows `null`, `[]`, `{}` or `false`
/// (the engine leaves empty optional fields out of the answer, see the doc's ground rules).
struct DocField {
    name: String,
    optional: bool,
}

/// The fenced blocks after the first prose line containing `marker`, up to the next heading.
fn blocks_after(marker: &str) -> Vec<String> {
    let lines: Vec<&str> = DOC.lines().collect();
    let mut fenced = false;
    let start = lines
        .iter()
        .position(|l| {
            if l.trim_start().starts_with("```") {
                fenced = !fenced;
            }
            !fenced && l.contains(marker)
        })
        .unwrap_or_else(|| panic!("marker {marker:?} not in the doc"));
    let mut blocks = Vec::new();
    let mut cur: Option<String> = None;
    for l in &lines[start + 1..] {
        if l.trim_start().starts_with("```") {
            match cur.take() {
                Some(b) => blocks.push(b),
                None => cur = Some(String::new()),
            }
            continue;
        }
        match &mut cur {
            Some(b) => {
                b.push_str(l);
                b.push('\n');
            }
            None if l.starts_with('#') => break,
            None => {}
        }
    }
    blocks
}

/// Field names of the objects at nesting `depth` (1 = the top level) in a JSON-like example;
/// `…`, `[Item]` and other shorthand inside the example are tolerated.
fn fields_at(block: &str, depth: usize) -> Vec<DocField> {
    let b: Vec<char> = block.chars().collect();
    let (mut d, mut i, mut out) = (0usize, 0usize, Vec::new());
    while i < b.len() {
        match b[i] {
            '{' | '[' => d += 1,
            '}' | ']' => {
                // Only the first object at `depth` counts (not a sibling list's rows).
                if d == depth && !out.is_empty() {
                    break;
                }
                d = d.saturating_sub(1);
            }
            '"' => {
                let end = (i + 1..b.len()).find(|&j| b[j] == '"').unwrap();
                let s: String = b[i + 1..end].iter().collect();
                let mut j = end + 1;
                while j < b.len() && b[j] == ' ' {
                    j += 1;
                }
                if b.get(j) == Some(&':') {
                    if d == depth {
                        let rest: String = b[j + 1..].iter().skip_while(|c| **c == ' ').collect();
                        let optional = ["null", "false", "[]", "{}"]
                            .iter()
                            .any(|e| rest.starts_with(e));
                        out.push(DocField { name: s, optional });
                    }
                    i = j;
                } else {
                    i = end;
                }
            }
            _ => {}
        }
        i += 1;
    }
    assert!(!out.is_empty(), "no fields at depth {depth} in:\n{block}");
    out
}

/// The `Fields of Item` list: `name?` may be absent, `images{}`/`files[]` are plain names.
fn item_fields() -> Vec<DocField> {
    // The list spans two doc lines, so it is cut out of the whole text.
    let start = DOC.find("`id, libraryId").expect("the Fields of Item list") + 1;
    let rest = &DOC[start..];
    let span = &rest[..rest.find('`').unwrap()];
    span.split(',')
        .map(|f| {
            let f = f.trim().trim_end_matches("{}").trim_end_matches("[]");
            DocField {
                optional: f.ends_with('?'),
                name: f.trim_end_matches('?').to_owned(),
            }
        })
        .collect()
}

fn check(what: &str, doc: &[DocField], real: &Value, errors: &mut Vec<String>) {
    let obj = real
        .as_object()
        .unwrap_or_else(|| panic!("{what}: the answer is not an object: {real}"));
    for f in doc {
        if !f.optional && !obj.contains_key(&f.name) {
            errors.push(format!("{what}: doc field `{}` missing in {real}", f.name));
        }
    }
}

async fn ok(w: &World, r: crate::common::Req<'_>) -> Value {
    let uri = r.uri.clone();
    let res = w.send(r).await;
    assert_eq!(
        res.status,
        StatusCode::OK,
        "{uri}: {}",
        String::from_utf8_lossy(&res.body)
    );
    res.json()
}

#[tokio::test]
async fn the_example_fields_of_the_key_routes_are_in_the_real_answers() {
    let w = world();
    let m = add_music(&w);
    let mut e = Vec::new();

    let health = ok(&w, get("/health")).await;
    check(
        "GET /health",
        &fields_at(&blocks_after("`GET /health`")[0], 1),
        &health,
        &mut e,
    );
    let system = ok(&w, get("/system")).await;
    check(
        "GET /system",
        &fields_at(&blocks_after("`GET /system`")[0], 1),
        &system,
        &mut e,
    );

    let login = ok(
        &w,
        get("/auth/login").method(Method::POST).json(json!({
            "username": "alice", "password": "secret-pass", "deviceId": "contract-1",
            "deviceName": "Contract", "client": "Swiftly", "clientVersion": "0"
        })),
    )
    .await;
    check(
        "POST /auth/login",
        &fields_at(&blocks_after("`POST /auth/login`")[1], 1),
        &login,
        &mut e,
    );
    let t = login["token"].as_str().unwrap().to_owned();

    let me = ok(&w, get("/me").token(&t)).await;
    check(
        "GET /me",
        &fields_at(&blocks_after("`GET /me`")[0], 1),
        &me,
        &mut e,
    );

    let libs = ok(&w, get("/libraries").token(&t)).await;
    let block = &blocks_after("`GET /libraries`")[0];
    check("GET /libraries", &fields_at(block, 1), &libs, &mut e);
    check(
        "GET /libraries[0]",
        &fields_at(block, 3),
        &libs["libraries"][0],
        &mut e,
    );

    // Two visible movies and a page of one: the example shows a page with a `nextCursor`.
    w.add_movies(&["Other".into()]);
    let page = ok(&w, get("/items?kind=movie&limit=1").token(&t)).await;
    let block = &blocks_after("`GET /items`")[0];
    check("GET /items", &fields_at(block, 1), &page, &mut e);
    let detail = ok(&w, get(&format!("/items/{}", w.movie)).token(&t)).await;
    check("GET /items/{id}", &item_fields(), &detail, &mut e);

    let home = ok(&w, get("/home").token(&t)).await;
    // `discover` and `requests` are absent while those features are off (the doc says so).
    let home_fields: Vec<DocField> = fields_at(&blocks_after("### `GET /home?")[0], 1)
        .into_iter()
        .map(|f| DocField {
            optional: f.optional || f.name == "discover" || f.name == "requests",
            ..f
        })
        .collect();
    check("GET /home", &home_fields, &home, &mut e);
    let search = ok(&w, get("/search?q=Movie").token(&t)).await;
    check(
        "GET /search",
        &fields_at(&blocks_after("### `GET /search?")[0], 1),
        &search,
        &mut e,
    );
    let sync = ok(&w, get("/sync").token(&t)).await;
    check(
        "GET /sync",
        &fields_at(&blocks_after("### `GET /sync?")[0], 1),
        &sync,
        &mut e,
    );

    // The example is a played item (`lastPlayedAt` exists only then).
    let ud = ok(
        &w,
        get(&format!("/user-data/{}", w.movie))
            .method(Method::PATCH)
            .token(&t)
            .json(json!({"played": true})),
    )
    .await;
    check(
        "GET /user-data/{id}",
        &fields_at(&blocks_after("`GET /user-data/{id}`")[0], 1),
        &ud,
        &mut e,
    );

    let plan = ok(
        &w,
        get("/playback/plan")
            .method(Method::POST)
            .token(&t)
            .json(json!({
                "itemId": w.movie.to_string(),
                "capabilities": {
                    "containers": ["matroska", "mp4"], "videoCodecs": ["h264", "hevc"],
                    "audioCodecs": ["aac", "eac3"], "subtitles": ["subrip"],
                    "maxHeight": 2160, "hdr": true, "dv": false
                }
            })),
    )
    .await;
    let block = &blocks_after("`POST /playback/plan`")[1];
    check("POST /playback/plan", &fields_at(block, 1), &plan, &mut e);
    check(
        "POST /playback/plan streams[0]",
        &fields_at(block, 3),
        &plan["streams"][0],
        &mut e,
    );
    // The sound track names its channels, the picture has none.
    let of = |kind: &str| {
        let all = plan["streams"].as_array().unwrap();
        all.iter().find(|s| s["kind"] == kind).unwrap().clone()
    };
    assert_eq!(of("audio")["channels"], 6);
    assert!(of("video").get("channels").is_none());

    let radio = ok(
        &w,
        get(&format!("/music/radio?seed={}&limit=5", m.t1)).token(&t),
    )
    .await;
    let row = &blocks_after("Wire rows (camelCase):")[0];
    check(
        "GET /music/radio tracks[0]",
        &fields_at(row, 1),
        &radio["tracks"][0],
        &mut e,
    );
    let audio = ok(
        &w,
        get(&format!("/music/tracks/{}/plan", m.t1))
            .method(Method::POST)
            .token(&t)
            .json(json!({"capabilities": {"containers": ["mp3", "flac"], "audioCodecs": ["mp3", "flac"]}})),
    )
    .await;
    let block = &blocks_after("### Audio plan: `POST /music/tracks/{id}/plan`")[0];
    check(
        "POST /music/tracks/{id}/plan",
        &fields_at(block, 1),
        &audio,
        &mut e,
    );

    assert!(e.is_empty(), "contract fields missing:\n{}", e.join("\n"));
}

/// Contract gaps 1-4: the marker header on every answer (also errors), `requestsSource`, and a
/// `features[]` that drops `quick-connect`, `requests` and `music-requests` while they are off.
#[tokio::test]
async fn marker_header_requests_source_and_switched_features() {
    let w = world();
    for uri in ["/health", "/system", "/no-such-route", "/me"] {
        let r = w.send(get(uri)).await;
        assert_eq!(r.headers["x-swiftly-engine"], "1.0", "{uri} {}", r.status);
    }
    let sys = w.send(get("/system")).await.json();
    assert_eq!(sys["apiVersion"], "1.0");
    let names: Vec<&str> = sys["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    // The test world: Quick Connect on, no Seerr and no music-requests service.
    assert!(names.contains(&"quick-connect"), "{names:?}");
    assert!(!names.contains(&"requests"), "{names:?}");
    assert!(!names.contains(&"music-requests"), "{names:?}");
    assert_eq!(sys["requestsEnabled"], false);
    assert_eq!(sys["requestsSource"], "off");

    // The same function with every switch off / on.
    use engine_api_swiftly::{FeatureSwitches, features};
    let off = features(FeatureSwitches::default());
    assert!(
        !off.iter()
            .any(|f| ["quick-connect", "requests", "music-requests"].contains(&f.as_str())),
        "{off:?}"
    );
    assert!(off.iter().any(|f| f == "play-plan"));
    let on = features(FeatureSwitches {
        quick_connect: true,
        requests: true,
        music_requests: true,
        music_fetch: true,
        ..FeatureSwitches::default()
    });
    for n in ["quick-connect", "requests", "music-requests"] {
        assert!(on.iter().any(|f| f == n), "{n} missing: {on:?}");
    }
}
