//! Per-library switches (`/admin/libraries/{id}/options`) and the fuller title edit (studios,
//! tags, cast, locked fields, refresh). The metadata store is a recorder; no network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::{FileRepo, Id, ItemRepo, LibraryRepo, MetaPatch, MetaRepo, PersonView};
use serde_json::json;

use crate::common::*;

#[derive(Default)]
struct Rec {
    log: Mutex<Vec<String>>,
    patches: Mutex<Vec<MetaPatch>>,
    locked: Mutex<Vec<String>>,
}

impl MetaRepo for Rec {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> engine_domain::Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_meta(
        &self,
        _: Id,
        p: MetaPatch,
        _: Vec<String>,
        _: i64,
    ) -> engine_domain::Result<Vec<String>> {
        let f = engine_domain::patch_fields(&p);
        self.patches.lock().unwrap().push(p);
        Ok(f)
    }
    fn values(&self, _: Id, kind: &str) -> engine_domain::Result<Vec<String>> {
        Ok(match kind {
            "studio" => vec!["Studio A".into()],
            "tag" => vec!["family".into()],
            _ => vec![],
        })
    }
    fn people(&self, _: Id) -> engine_domain::Result<Vec<PersonView>> {
        Ok(vec![PersonView {
            person_id: Id::from_bytes([9; 16]),
            name: "Act One".into(),
            kind: "actor".into(),
            role: Some("Hero".into()),
            tmdb_id: Some(77),
        }])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> engine_domain::Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, f: Vec<String>) -> engine_domain::Result<()> {
        *self.locked.lock().unwrap() = f;
        Ok(())
    }
    fn mark_meta_stale(&self, items: &[Id]) -> engine_domain::Result<()> {
        self.log
            .lock()
            .unwrap()
            .push(format!("stale {}", items.len()));
        Ok(())
    }
}

fn put(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::PUT).token(token).json(body)
}

#[tokio::test]
async fn library_options_default_to_everything_working_and_change_one_switch_at_a_time() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let uri = format!("/admin/libraries/{}/options", w.lib_movies);
    // Nothing configured: the defaults.
    let r = w.send(get(&uri).token(&root)).await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["nfoRead"], true);
    assert_eq!(j["nfoWrite"], false);
    assert_eq!(j["chapterImages"], true);
    assert_eq!(j["trickplay"], true);
    assert_eq!(j["introDetection"], true);
    assert_eq!(j["watch"], true);
    assert!(j.get("language").is_none());
    // Only administrators.
    assert_eq!(
        w.send(get(&uri).token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(put(&uri, &bob, json!({"trickplay": false})))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    // One switch changes, the rest stays.
    let r = w
        .send(put(
            &uri,
            &root,
            json!({"trickplay": false, "language": "de", "country": "AT", "watch": false}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let lib = LibraryRepo::get(&w.repos, w.lib_movies).unwrap();
    assert!(!lib.options.trickplay && !lib.options.watch);
    assert!(lib.options.chapter_images && lib.options.nfo_read);
    assert_eq!(lib.language.as_deref(), Some("de"));
    assert_eq!(lib.country.as_deref(), Some("AT"));
    // The other libraries are untouched.
    let other = LibraryRepo::get(&w.repos, w.lib_shows).unwrap();
    assert!(other.options.trickplay && other.options.watch);
    // An empty language clears it; a bad one is refused and nothing changes.
    let r = w.send(put(&uri, &root, json!({"language": ""}))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        LibraryRepo::get(&w.repos, w.lib_movies)
            .unwrap()
            .language
            .is_none()
    );
    for bad in [
        json!({"language": "German"}),
        json!({"country": "de"}),
        json!({"unknown": true}),
    ] {
        let r = w.send(put(&uri, &root, bad.clone())).await;
        assert!(r.status.is_client_error(), "{bad}");
    }
    assert!(
        !LibraryRepo::get(&w.repos, w.lib_movies)
            .unwrap()
            .options
            .trickplay
    );
    // The older NFO route and the new switch are one setting.
    let r = w
        .send(put(
            &format!("/admin/libraries/{}/save-nfo", w.lib_movies),
            &root,
            json!({"enabled": true}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get(&uri).token(&root)).await.json()["nfoWrite"],
        true
    );
}

#[tokio::test]
async fn the_edit_sheet_reads_and_writes_studios_tags_cast_and_locks() {
    let rec = Arc::new(Rec::default());
    let ident = Arc::new(NoIdent);
    let w = world_ident(Arc::clone(&rec) as _, ident);
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    let m = w.movie;
    let uri = format!("/admin/items/{m}");
    // Everybody else: no.
    assert_eq!(
        w.send(get(&format!("{uri}/edit")).token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    let j = w
        .send(get(&format!("{uri}/edit")).token(&root))
        .await
        .json();
    assert_eq!(j["studios"], json!(["Studio A"]));
    assert_eq!(j["tags"], json!(["family"]));
    assert_eq!(j["people"][0]["name"], "Act One");
    assert_eq!(j["people"][0]["role"], "Hero");
    // Write studios, tags and a reordered cast with a new line; the known person keeps the provider id.
    let r = w
        .send(get(&uri).method(Method::PATCH).token(&root).json(json!({
            "studios": ["Studio B", "studio b", "Studio A"],
            "tags": ["kids"],
            "people": [
                {"name": "New Face", "kind": "Director"},
                {"name": "Act One", "kind": "actor", "role": "Hero"}
            ],
            "lockedFields": ["overview"]
        })))
        .await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let p = rec.patches.lock().unwrap()[0].clone();
    assert_eq!(p.studios, Some(vec!["Studio B".into(), "Studio A".into()]));
    assert_eq!(p.tags, Some(vec!["kids".into()]));
    let people = p.people.unwrap();
    assert_eq!(people[0].name, "New Face");
    assert_eq!(people[0].kind, "director");
    assert_eq!(people[1].tmdb_id, Some(77));
    // What the call wrote stays locked, and so does what was named.
    let locked = rec.locked.lock().unwrap().clone();
    for f in ["studios", "tags", "people", "overview"] {
        assert!(locked.contains(&f.to_owned()), "{f} in {locked:?}");
    }
    // A list alone sets exactly those locks and writes nothing else.
    let r = w
        .send(
            get(&uri)
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"lockedFields": ["title"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.locked.lock().unwrap().clone(), ["title"]);
    assert_eq!(rec.patches.lock().unwrap().len(), 1);
    // Bad input is refused and writes nothing.
    let before = rec.patches.lock().unwrap().len();
    for bad in [
        json!({"lockedFields": ["nonsense"]}),
        json!({"people": [{"name": "X", "kind": "wizard"}]}),
        json!({"people": [{"name": " ", "kind": "actor"}]}),
        json!({"tags": [""]}),
    ] {
        let r = w
            .send(
                get(&uri)
                    .method(Method::PATCH)
                    .token(&root)
                    .json(bad.clone()),
            )
            .await;
        assert!(r.status.is_client_error(), "{bad}");
    }
    assert_eq!(rec.patches.lock().unwrap().len(), before);
}

#[tokio::test]
async fn refreshing_one_title_marks_it_for_a_new_read_and_only_for_administrators() {
    let rec = Arc::new(Rec::default());
    let w = world_ident(Arc::clone(&rec) as _, Arc::new(NoIdent));
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let uri = format!("/admin/items/{}/refresh", w.movie);
    let r = w
        .send(get(&uri).method(Method::POST).token(&bob).json(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.log.lock().unwrap().is_empty());
    let r = w
        .send(
            get(&uri)
                .method(Method::POST)
                .token(&root)
                .json(json!({"replaceImages": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.log.lock().unwrap().clone(), ["stale 1"]);
    // A series takes its seasons and episodes along.
    let r = w
        .send(
            get(&format!("/admin/items/{}/refresh", w.series))
                .method(Method::POST)
                .token(&root)
                .json(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let log = rec.log.lock().unwrap().clone();
    let n: usize = log[1].trim_start_matches("stale ").parse().unwrap();
    assert!(n >= 4, "series + season + 2 episodes, got {n}");
}

/// A scan skips a file marked unreadable until it changes on disk: "refresh" is the way out.
#[tokio::test]
async fn refreshing_a_title_gives_its_unreadable_files_another_go() {
    let w = world_ident(Arc::new(Rec::default()), Arc::new(NoIdent));
    let root = w.login("root").await;
    let first_file = |item: Id| ItemRepo::by_id(&w.repos, item).unwrap().unwrap().files[0].id;
    let state = |file: Id| {
        let f = FileRepo::get(&w.repos, file).unwrap().unwrap();
        (f.unreadable_since, f.probe_tier)
    };
    let (film, second) = (first_file(w.movie), first_file(w.ep2));
    for f in [film, w.ep1_file] {
        FileRepo::mark_unreadable(&w.repos, f, 5).unwrap();
        assert_eq!(state(f), (Some(5), 1));
    }
    let refresh = async |item: Id| {
        let uri = format!("/admin/items/{item}/refresh");
        let r = get(&uri).method(Method::POST).token(&root).json(json!({}));
        assert_eq!(w.send(r).await.status, StatusCode::NO_CONTENT);
    };
    refresh(w.movie).await;
    assert_eq!(state(film), (None, 0));
    assert_eq!(state(w.ep1_file), (Some(5), 1), "another title");
    // The file hangs on an episode, two levels below the series.
    refresh(w.series).await;
    assert_eq!(state(w.ep1_file), (None, 0));
    assert_eq!(state(second), (None, 1), "a good file is not read again");
}

struct NoIdent;
impl engine_domain::Identifier for NoIdent {
    fn search(
        &self,
        _: &str,
        _: &str,
        _: Option<i32>,
    ) -> engine_domain::Result<Vec<engine_domain::RemoteHit>> {
        Ok(vec![])
    }
    fn identify(&self, _: Id, _: engine_domain::Provider, _: &str) -> engine_domain::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn an_administrator_renames_a_library_and_nothing_else_changes() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let uri = format!("/admin/libraries/{}", w.lib_movies);
    let rename = async |t: &str, name: &str| {
        let r = get(&uri).method(Method::PATCH).token(t);
        w.send(r.json(json!({ "name": name }))).await
    };
    let before = LibraryRepo::get(&w.repos, w.lib_movies).unwrap();
    let other = LibraryRepo::get(&w.repos, w.lib_shows).unwrap().name;
    assert_eq!(rename(&bob, "Mine").await.status, StatusCode::FORBIDDEN);
    for bad in ["", "  ", "two\nlines", &"x".repeat(129), &other] {
        let r = rename(&root, bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert_eq!(LibraryRepo::get(&w.repos, w.lib_movies).unwrap(), before);
    let r = rename(&root, "  Kinoabend ").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["name"], "Kinoabend");
    // A person sees the new name under the old id.
    let seen = w.send(get("/libraries").token(&bob)).await.json();
    let mine = seen["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == json!(w.lib_movies))
        .cloned();
    assert_eq!(mine.unwrap()["name"], "Kinoabend");
}
