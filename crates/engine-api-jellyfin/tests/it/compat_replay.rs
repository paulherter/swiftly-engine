//! G11: replays every `tests/compat/<client>.json` (the calls of one Jellyfin client) against a
//! seeded library. A request fails the test on any 404 (unless the file marks it `data404`: the
//! DATA may be missing in the seed), 405 or 5xx, unless it is listed in the file's `known_gap`.
//! A `known_gap` entry that now works must be removed, so the list only ever shrinks.
//!
//! Format: `{"client", "note", "known_gap": ["METHOD /path/template"], "requests":
//! [{"method", "path", "data404"?, "body"?}]}`; placeholders: {user} {item} {series} {season}
//! {library} {person} {studio} {playlist} {session} (alice's own signed-in device) {source} (the movie's file) {token} (the signed-in token, for `ApiKey` URLs).
//! Optional `"auth"` per file picks how the client writes its Authorization header (`swiftfin`,
//! `findroid`, `androidtv`, `kodi`; none = the plain test header + X-Emby-Token) and per request:
//! `"device"` (the call is made as that device id, so a sign-in does not replace the replay's token), `"accept": [401]` (extra
//! statuses a call may answer; 401/403 otherwise fail a signed-in call), `"client"` (client header, no token: the calls before sign-in) or `"none"` (no header at all:
//! URLs a player or image loader fetches with `ApiKey` in the query or with nothing).
//! Refresh a file by reading the client's source for the calls it makes (logic only), never by
//! copying code.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};
use serde_json::Value;

fn fill(w: &common::World, session: &str, t: &str) -> String {
    let studio = engine_api_jellyfin::dto::studio_id("Studio One").to_string();
    t.replace("{user}", &w.alice.to_string())
        .replace("{item}", &w.movie.to_string())
        .replace("{source}", &w.movie_file.to_string())
        .replace("{series}", &w.series.to_string())
        .replace("{season}", &w.season1.to_string())
        .replace("{library}", &w.lib_movies.to_string())
        .replace(
            "{person}",
            &engine_domain::Id::from_bytes([9; 16]).to_string(),
        )
        .replace("{studio}", &studio)
        .replace(
            "{playlist}",
            &engine_domain::Id::from_bytes([7; 16]).to_string(),
        )
        .replace("{session}", session)
}

/// The Authorization header a client writes, as its source builds it.
fn client_header(style: &str, token: Option<&str>, user: &str) -> String {
    match style {
        // jellyfin-sdk-swift: dictionary order (Token first), percent-encoded, quoted.
        "swiftfin" => {
            let t = token
                .map(|t| format!("Token=\"{t}\", "))
                .unwrap_or_default();
            format!(
                "MediaBrowser {t}Device=\"iPhone%2015\", Client=\"Swiftfin%20iOS\", Version=\"1.0.0\", DeviceId=\"iOS_8F2A\""
            )
        }
        "findroid" => {
            let t = token
                .map(|t| format!(", Token=\"{t}\""))
                .unwrap_or_default();
            format!(
                "MediaBrowser Client=\"Findroid\", Version=\"0.14.0\", DeviceId=\"3f9a1c2b7d\", Device=\"Pixel%208\"{t}"
            )
        }
        "androidtv" => {
            let t = token
                .map(|t| format!(", Token=\"{t}\""))
                .unwrap_or_default();
            format!(
                "MediaBrowser Client=\"Jellyfin Android TV\", Device=\"Shield\", DeviceId=\"atv-1\", Version=\"0.19.1\"{t}"
            )
        }
        // jellyfin-kodi: values NOT quoted, UserId + Token appended once signed in.
        "kodi" => {
            let t = token
                .map(|t| format!(", UserId={user}, Token={t}"))
                .unwrap_or_default();
            format!(
                "MediaBrowser Client=Jellyfin%20for%20Kodi, Device=Living%20room, DeviceId=kodi-1, Version=1.2.3{t}"
            )
        }
        other => panic!("unknown auth style {other}"),
    }
}

fn dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat")
}

#[tokio::test]
async fn every_client_replay_file_is_served() {
    let mut files: Vec<_> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    assert!(files.len() >= 10, "replay files went missing: {files:?}");
    let mut problems: Vec<String> = Vec::new();
    let mut total = 0usize;
    for file in &files {
        let doc: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        // Files with an `api` belong to another router (swiftly-player-engine.json to
        // engine-api-swiftly, swiftly-player-seerr.json to engine-api-seerr); each has its own replay.
        if doc.get("api").is_some() {
            continue;
        }
        let client = doc["client"].as_str().unwrap().to_owned();
        let gaps: Vec<String> = doc["known_gap"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g.as_str().unwrap().to_owned())
            .collect();
        // a fresh world per client: replays change state (favourites, played flags)
        let w = world();
        {
            use engine_domain::UserRepo;
            let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
            policy.is_administrator = true;
            UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
        }
        let tok = w.login("alice").await;
        let user = w.alice.to_string();
        // {session}: the signed-in device itself, so remote control and hand-over reach a real session.
        let own = w.send(get("/Sessions").token(&tok)).await;
        let session = own.json()[0]["Id"].as_str().unwrap().to_owned();
        let mut hit_gaps = std::collections::BTreeSet::new();
        let mut n = 0usize;
        for rq in doc["requests"].as_array().unwrap() {
            let method = rq["method"].as_str().unwrap();
            let tpl = rq["path"].as_str().unwrap();
            let data404 = rq["data404"].as_bool().unwrap_or(false);
            let path = fill(&w, &session, &tpl.replace("{token}", &tok));
            let key = format!("{method} {}", tpl.split('?').next().unwrap());
            // `"device"`: this call is made as another device (a second sign-in must not replace
            // the token of the one the replay runs on).
            let base = match rq["device"].as_str() {
                Some(d) => common::get_dev(&path, d),
                None => get(&path),
            };
            let mut req = base.method(Method::from_bytes(method.as_bytes()).unwrap());
            let mode = rq["auth"].as_str().unwrap_or("token");
            match (doc["auth"].as_str(), mode) {
                (None, _) => req = req.token(&tok),
                (Some(_), "none") => req.headers.clear(),
                (Some(style), "client") => {
                    req.headers = vec![("authorization", client_header(style, None, &user))]
                }
                (Some(style), _) => {
                    req.headers = vec![("authorization", client_header(style, Some(&tok), &user))]
                }
            }
            if let Some(b) = rq.get("body") {
                req = req.json(serde_json::from_str(&fill(&w, &session, &b.to_string())).unwrap());
            }
            let r = w.send(req).await;
            n += 1;
            if path.contains('{') {
                problems.push(format!("{client}: unfilled placeholder in {tpl}"));
            }
            // A signed-in call that answers 401/403 is a failure too (a replay that lost its
            // token would otherwise pass on "not a 404"); `"accept": [401]` names the answers a
            // call may legitimately give (a wrong secret, say).
            let accepted = rq["accept"].as_array().is_some_and(|a| {
                a.iter()
                    .any(|c| c.as_u64() == Some(u64::from(r.status.as_u16())))
            });
            let denied = matches!(r.status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                && mode == "token"
                && !accepted;
            let failed = r.status == StatusCode::METHOD_NOT_ALLOWED
                || r.status.is_server_error()
                || denied
                || (r.status == StatusCode::NOT_FOUND && !data404);
            if gaps.contains(&key) {
                hit_gaps.insert(key.clone());
                if !failed {
                    problems.push(format!(
                        "{client}: {key} works now, remove it from known_gap"
                    ));
                }
            } else if failed {
                problems.push(format!(
                    "{client}: {method} {tpl} -> {} {}",
                    r.status,
                    String::from_utf8_lossy(&r.body)
                        .chars()
                        .take(160)
                        .collect::<String>()
                ));
            }
        }
        for g in &gaps {
            if !hit_gaps.contains(g) {
                problems.push(format!("{client}: known_gap entry {g} matches no request"));
            }
        }
        assert!(n >= 20, "{client}: only {n} requests");
        total += n;
        eprintln!("{client}: {n} requests replayed, {} known gaps", gaps.len());
    }
    assert!(
        problems.is_empty(),
        "compat replay failed:\n{}",
        problems.join("\n")
    );
    eprintln!("replayed {total} requests from {} clients", files.len());
}

/// Every recorded `PlaybackInfo` of the apps that names its tracks gets the same answer whatever
/// language the person set: an explicit choice is the app's.
#[tokio::test]
async fn an_app_that_names_its_tracks_is_not_touched_by_the_persons_language() {
    use engine_domain::{FileRepo, StreamKind, StreamRow, UserRepo};
    let w = world();
    let tok = w.login("alice").await;
    let mut info = FileRepo::media_info(&w.repos, w.movie_file)
        .unwrap()
        .unwrap();
    for (idx, kind, codec) in [
        (3, StreamKind::Audio, "aac"),
        (4, StreamKind::Subtitle, "subrip"),
    ] {
        info.streams.push(StreamRow {
            idx,
            kind: Some(kind),
            codec: Some(codec.into()),
            language: Some("deu".into()),
            ..StreamRow::default()
        });
    }
    FileRepo::set_probe(&w.repos, w.movie_file, info).unwrap();
    let mut asked = 0;
    for file in std::fs::read_dir(dir()).unwrap() {
        let path = file.unwrap().path();
        let doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for rq in doc["requests"].as_array().into_iter().flatten() {
            let choice = &rq["body"]["AudioStreamIndex"];
            let tpl = rq["path"].as_str().unwrap();
            if !choice.is_i64() || !tpl.contains("/PlaybackInfo") {
                continue;
            }
            asked += 1;
            let uri = fill(&w, "", tpl);
            let body: Value = serde_json::from_str(&fill(&w, "", &rq["body"].to_string())).unwrap();
            let mut answers = Vec::new();
            for config in [
                serde_json::json!({}),
                serde_json::json!({"AudioLanguagePreference": "de",
                    "SubtitleLanguagePreference": "de", "SubtitleMode": "Always"}),
            ] {
                UserRepo::set_config(&w.repos, w.alice, config).unwrap();
                let r = w
                    .send(
                        get(&uri)
                            .method(Method::POST)
                            .token(&tok)
                            .json(body.clone()),
                    )
                    .await;
                assert_eq!(r.status, StatusCode::OK, "{}: {uri}", path.display());
                answers.push(r.json()["MediaSources"].clone());
            }
            assert_eq!(answers[0], answers[1], "{}: {uri}", path.display());
            assert_eq!(&answers[0][0]["DefaultAudioStreamIndex"], choice);
        }
    }
    assert!(asked >= 2, "the recorded choices went missing");
}
