//! Behaviour of the browse and admin routes added for client compatibility (P0-5).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{get, world_with};
use engine_domain::{Id, MetaPatch, MetaRepo, PersonRow, PersonView, Result};
use serde_json::{Value, json};

struct Meta;

fn person() -> PersonRow {
    PersonRow {
        id: Id::from_bytes([9; 16]),
        name: "Act One".into(),
        overview: Some("Bio".into()),
        birth_date: None,
        tmdb_id: None,
    }
}

impl MetaRepo for Meta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, _: Id, kind: &str) -> Result<Vec<String>> {
        Ok(match kind {
            "genre" => vec!["Drama".into()],
            "studio" => vec!["Studio One".into()],
            _ => vec![],
        })
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
    fn persons(&self, term: &str, _: u32, _: u32) -> Result<Vec<PersonRow>> {
        Ok(if "act one".contains(&term.to_lowercase()) {
            vec![person()]
        } else {
            vec![]
        })
    }
    fn person_by_name(&self, name: &str) -> Result<Option<PersonRow>> {
        Ok(name.eq_ignore_ascii_case("act one").then(person))
    }
    fn person_items(&self, _: Id) -> Result<Vec<Id>> {
        Ok(vec![Id::from_bytes([0; 16])])
    }
}

#[derive(Default)]
struct Rec(Mutex<Vec<String>>);

impl engine_api_jellyfin::Hooks for Rec {
    fn scan_library(&self, id: Id) {
        self.0.lock().unwrap().push(format!("lib {id}"));
    }
    fn scan_all(&self) {
        self.0.lock().unwrap().push("all".into());
    }
}

fn make_admin(w: &common::World) {
    use engine_domain::UserRepo;
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
}

async fn j(w: &common::World, path: &str, tok: &str) -> (StatusCode, Value) {
    let r = w.send(get(path).token(tok)).await;
    (r.status, r.json())
}

#[tokio::test]
async fn counts_filters_years_and_studios() {
    let w = world_with(|c| c.with_meta(Arc::new(Meta)));
    let tok = w.login("alice").await;
    let (st, v) = j(&w, "/Items/Counts", &tok).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["MovieCount"], 1);
    assert_eq!(v["SeriesCount"], 1);
    assert_eq!(v["EpisodeCount"], 2);
    let (_, v) = j(&w, "/Items/Filters?IncludeItemTypes=Movie", &tok).await;
    assert_eq!(v["Genres"], json!(["Drama"]));
    assert_eq!(v["Years"], json!([2020]));
    let (_, v) = j(&w, "/Items/Filters2?IncludeItemTypes=Movie", &tok).await;
    assert_eq!(v["Genres"][0]["Name"], "Drama");
    let (_, v) = j(&w, "/Years", &tok).await;
    assert_eq!(v["Items"][0]["Name"], "2020");
    assert_eq!(v["Items"][0]["Type"], "Year");
    assert_eq!(j(&w, "/Years/1999", &tok).await.0, StatusCode::NOT_FOUND);
    let (_, v) = j(&w, "/Studios", &tok).await;
    assert_eq!(v["Items"][0]["Name"], "Studio One");
    let sid = v["Items"][0]["Id"].as_str().unwrap().to_owned();
    // StudioIds narrows /Items; an unknown studio id gives nothing.
    let (_, v) = j(
        &w,
        &format!("/Items?Recursive=true&IncludeItemTypes=Movie&StudioIds={sid}"),
        &tok,
    )
    .await;
    assert_eq!(v["TotalRecordCount"], 1);
    let (_, v) = j(
        &w,
        &format!(
            "/Items?Recursive=true&IncludeItemTypes=Movie&StudioIds={}",
            "0".repeat(32)
        ),
        &tok,
    )
    .await;
    assert_eq!(v["TotalRecordCount"], 0);
}

#[tokio::test]
async fn persons_and_search_hints() {
    let w = world_with(|c| c.with_meta(Arc::new(Meta)));
    let tok = w.login("alice").await;
    // The fake credits the person to an id that is no item: not visible, so not listed.
    let (st, v) = j(&w, "/Persons?searchTerm=act", &tok).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["TotalRecordCount"], 0);
    assert_eq!(
        j(&w, "/Persons/Act%20One", &tok).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, v) = j(&w, "/Search/Hints?searchTerm=Movie", &tok).await;
    assert_eq!(v["SearchHints"][0]["Name"], "Movie");
    assert_eq!(v["SearchHints"][0]["Type"], "Movie");
    let (_, v) = j(&w, "/Search/Hints?searchTerm=", &tok).await;
    assert_eq!(v["TotalRecordCount"], 0);
}

#[tokio::test]
async fn users_list_and_admin_routes_follow_the_role() {
    let w = common::world();
    make_admin(&w);
    let alice = w.login("alice").await;
    let bob = w.login("bob").await;
    let (_, v) = j(&w, "/Users", &alice).await;
    assert!(v.as_array().unwrap().len() >= 2);
    let (_, v) = j(&w, "/Users", &bob).await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["Name"], "bob");
    for (m, p) in [
        (Method::POST, "/Library/Refresh"),
        (Method::POST, "/System/Restart"),
        (Method::GET, "/ScheduledTasks"),
        (Method::GET, "/System/Logs"),
        (Method::GET, "/System/Info/Storage"),
        (Method::GET, "/Library/VirtualFolders"),
    ] {
        let r = w.send(get(p).method(m.clone()).token(&bob)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} for a non-admin");
        let r = w.send(get(p).method(m.clone()).token(&alice)).await;
        assert!(r.status.is_success(), "{m} {p} for the admin: {}", r.status);
    }
}

#[tokio::test]
async fn refresh_calls_the_scan_hooks() {
    let rec = Arc::new(Rec::default());
    let mut w = common::world();
    make_admin(&w);
    w.app = engine_api_jellyfin::router_with_hooks(
        w.core.clone(),
        std::time::Duration::from_secs(30),
        engine_api_jellyfin::SocketConfig::default(),
        Arc::clone(&rec) as Arc<dyn engine_api_jellyfin::Hooks>,
    );
    let tok = w.login("alice").await;
    let r = w
        .send(get("/Library/Refresh").method(Method::POST).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(
            get(&format!("/Items/{}/Refresh", w.lib_movies))
                .method(Method::POST)
                .token(&tok),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let log = rec.0.lock().unwrap().clone();
    assert_eq!(log[0], "all");
    assert_eq!(log[1], format!("lib {}", w.lib_movies));
}
