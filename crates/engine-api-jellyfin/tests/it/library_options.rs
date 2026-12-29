//! Library options over the Jellyfin routes (`LibraryOptions` in `VirtualFolders`, the POST that
//! sets them), the fuller `POST /Items/{id}` (Studios, Tags, People, LockedFields) and
//! `POST /Items/{id}/Refresh` on a title. The metadata store is a recorder; no network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::{Id, LibraryRepo, MetaPatch, MetaRepo, PersonView, UserRepo};
use serde_json::json;

use crate::common::*;

#[derive(Default)]
struct Rec {
    patches: Mutex<Vec<MetaPatch>>,
    locked: Mutex<Option<Vec<String>>>,
    stale: Mutex<Vec<usize>>,
}

impl MetaRepo for Rec {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> engine_domain::Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_meta(
        &self,
        _: Id,
        p: MetaPatch,
        locked: Vec<String>,
        _: i64,
    ) -> engine_domain::Result<Vec<String>> {
        let f = engine_domain::patch_fields(&p);
        self.patches.lock().unwrap().push(p);
        *self.locked.lock().unwrap() = Some(locked);
        Ok(f)
    }
    fn values(&self, _: Id, _: &str) -> engine_domain::Result<Vec<String>> {
        Ok(vec![])
    }
    fn people(&self, _: Id) -> engine_domain::Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> engine_domain::Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, f: Vec<String>) -> engine_domain::Result<()> {
        *self.locked.lock().unwrap() = Some(f);
        Ok(())
    }
    fn mark_meta_stale(&self, items: &[Id]) -> engine_domain::Result<()> {
        self.stale.lock().unwrap().push(items.len());
        Ok(())
    }
}

#[derive(Default)]
struct Scans(Mutex<Vec<String>>);

impl engine_api_jellyfin::Hooks for Scans {
    fn scan_library(&self, id: Id) {
        self.0.lock().unwrap().push(format!("lib {id}"));
    }
    fn scan_all(&self) {
        self.0.lock().unwrap().push("all".into());
    }
    fn scan_title(&self, _: engine_domain::Provider, _: &str) {}
    fn scan_paths(&self, p: Vec<PathBuf>) {
        self.0.lock().unwrap().push(format!("paths {}", p.len()));
    }
}

fn setup() -> (World, Arc<Rec>, Arc<Scans>) {
    let rec = Arc::new(Rec::default());
    let r2 = Arc::clone(&rec);
    let mut w = world_with(move |c| c.with_meta(r2));
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let scans = Arc::new(Scans::default());
    w.app = engine_api_jellyfin::router_with_hooks(
        w.core.clone(),
        std::time::Duration::from_secs(30),
        engine_api_jellyfin::SocketConfig::default(),
        Arc::clone(&scans) as Arc<dyn engine_api_jellyfin::Hooks>,
    );
    (w, rec, scans)
}

fn post(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::POST).token(token).json(body)
}

#[tokio::test]
async fn library_options_are_listed_with_the_folders_and_set_one_switch_at_a_time() {
    let (w, _, _) = setup();
    let (tok, bob) = (w.login("alice").await, w.login("bob").await);
    let find = |j: &serde_json::Value| {
        j.as_array()
            .unwrap()
            .iter()
            .find(|f| f["ItemId"] == w.lib_movies.to_string())
            .unwrap()["LibraryOptions"]
            .clone()
    };
    // Nothing configured: everything on, writing NFO files off.
    let o = find(
        &w.send(get("/Library/VirtualFolders").token(&tok))
            .await
            .json(),
    );
    assert_eq!(o["EnableRealtimeMonitor"], true);
    assert_eq!(o["SaveLocalMetadata"], false);
    assert_eq!(o["LocalMetadataReaderOrder"], json!(["Nfo"]));
    assert_eq!(o["EnableTrickplayImageExtraction"], true);
    assert_eq!(o["EnableChapterImageExtraction"], true);
    assert_eq!(o["EnableIntroDetection"], true);

    let uri = "/Library/VirtualFolders/LibraryOptions";
    let id = w.lib_movies.to_string();
    let body = json!({"Id": id, "LibraryOptions": {"EnableRealtimeMonitor": false,
        "EnableTrickplayImageExtraction": false, "PreferredMetadataLanguage": "de",
        "MetadataCountryCode": "AT"}});
    assert_eq!(
        w.send(post(uri, &bob, body.clone())).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(post(uri, &tok, body)).await.status,
        StatusCode::NO_CONTENT
    );
    let lib = LibraryRepo::get(&w.repos, w.lib_movies).unwrap();
    assert!(!lib.options.watch && !lib.options.trickplay);
    // What the body did not name stays.
    assert!(lib.options.chapter_images && lib.options.nfo_read && lib.options.intro_detection);
    assert_eq!(lib.language.as_deref(), Some("de"));
    let o = find(
        &w.send(get("/Library/VirtualFolders").token(&tok))
            .await
            .json(),
    );
    assert_eq!(o["EnableRealtimeMonitor"], false);
    assert_eq!(o["PreferredMetadataLanguage"], "de");
    // Reader order without Nfo turns reading off; the saver list turns writing on.
    let body = json!({"Id": id, "LibraryOptions": {"LocalMetadataReaderOrder": [],
        "MetadataSavers": ["Nfo"]}});
    assert_eq!(
        w.send(post(uri, &tok, body)).await.status,
        StatusCode::NO_CONTENT
    );
    let lib = LibraryRepo::get(&w.repos, w.lib_movies).unwrap();
    assert!(!lib.options.nfo_read && lib.options.nfo_write && !lib.options.watch);
    // No Id: a bad request.
    let r = w.send(post(uri, &tok, json!({"LibraryOptions": {}}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_item_update_takes_studios_tags_people_and_the_locked_fields() {
    let (w, rec, _) = setup();
    let tok = w.login("alice").await;
    let uri = format!("/Items/{}", w.movie);
    let body = json!({
        "Studios": [{"Name": "Studio B"}, {"Name": "Studio A"}],
        "Tags": ["kids"],
        "People": [
            {"Name": "New Face", "Type": "Director"},
            {"Name": "Act One", "Type": "Actor", "Role": "Hero"},
            {"Name": "Skip Me", "Type": "Composer"}
        ],
        "LockedFields": ["Overview", "Cast", "Nonsense"]
    });
    let r = w.send(post(&uri, &tok, body)).await;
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
    assert_eq!(
        people.len(),
        2,
        "a type the engine does not keep is left out"
    );
    assert_eq!(
        (people[0].name.as_str(), people[0].kind.as_str()),
        ("New Face", "director")
    );
    assert_eq!(people[1].role.as_deref(), Some("Hero"));
    // The named locks and what the call wrote are kept; unknown names are ignored.
    let locked = rec.locked.lock().unwrap().clone().unwrap();
    for f in ["overview", "people", "studios", "tags"] {
        assert!(locked.contains(&f.to_owned()), "{f} in {locked:?}");
    }
    assert!(!locked.iter().any(|f| f.eq_ignore_ascii_case("nonsense")));

    // An empty list opens the locks Jellyfin knows; a body without the key leaves them alone.
    let r = w
        .send(post(&uri, &tok, json!({"Tags": ["x"], "LockedFields": []})))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let locked = rec.locked.lock().unwrap().clone().unwrap();
    assert!(!locked.contains(&"overview".to_owned()), "{locked:?}");
}

#[tokio::test]
async fn refreshing_a_title_reads_it_again_and_a_library_still_scans() {
    let (w, rec, scans) = setup();
    let (tok, bob) = (w.login("alice").await, w.login("bob").await);
    let item = format!("/Items/{}/Refresh", w.movie);
    assert_eq!(
        w.send(post(&item, &bob, json!({}))).await.status,
        StatusCode::FORBIDDEN
    );
    assert!(rec.stale.lock().unwrap().is_empty());
    // A title: marked for a new read; never a scan of everything.
    let r = w
        .send(post(
            &format!("{item}?ReplaceAllImages=true"),
            &tok,
            json!({}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.stale.lock().unwrap().clone(), [1]);
    assert!(
        scans.0.lock().unwrap()[0].starts_with("paths"),
        "{:?}",
        scans.0.lock().unwrap()
    );
    // A library id: a library scan as before, nothing marked.
    let r = w
        .send(post(
            &format!("/Items/{}/Refresh", w.lib_movies),
            &tok,
            json!({}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.stale.lock().unwrap().len(), 1);
    assert_eq!(scans.0.lock().unwrap()[1], format!("lib {}", w.lib_movies));
}
