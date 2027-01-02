//! The whole way of a Simkl link against an imitation of their server.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::{
    Id, Provider, ShelfTitle, WatchLink, WatchRef, WatchShelf, WatchSyncRepo, watch_keys,
};
use engine_requests::crypto::Seal;
use engine_scrobble::mock::Server;
use engine_scrobble::simkl::{Count, Simkl, SimklConfig, SimklView};
use serde_json::{Value, json};

use crate::common::{Settings, USER, id};

type Refs = HashMap<(Id, String), WatchRef>;

#[derive(Default)]
struct Repo {
    links: Mutex<HashMap<Id, WatchLink>>,
    refs: Mutex<Refs>,
}

impl WatchSyncRepo for Repo {
    fn watch_link(&self, user: Id, _s: &str) -> engine_domain::Result<Option<WatchLink>> {
        Ok(self.links.lock().unwrap().get(&user).cloned())
    }
    fn watch_links(&self, _s: &str) -> engine_domain::Result<Vec<WatchLink>> {
        Ok(self.links.lock().unwrap().values().cloned().collect())
    }
    fn put_watch_link(&self, l: &WatchLink) -> engine_domain::Result<()> {
        self.links.lock().unwrap().insert(l.user_id, l.clone());
        Ok(())
    }
    fn delete_watch_link(&self, user: Id, _s: &str) -> engine_domain::Result<()> {
        self.links.lock().unwrap().remove(&user);
        self.refs.lock().unwrap().retain(|k, _| k.0 != user);
        Ok(())
    }
    fn watch_refs(&self, user: Id, _s: &str) -> engine_domain::Result<Vec<WatchRef>> {
        let refs = self.refs.lock().unwrap();
        Ok(refs
            .iter()
            .filter(|(k, _)| k.0 == user)
            .map(|(_, r)| r.clone())
            .collect())
    }
    fn put_watch_refs(&self, user: Id, _s: &str, new: Vec<WatchRef>) -> engine_domain::Result<()> {
        let mut refs = self.refs.lock().unwrap();
        for r in new {
            refs.insert((user, r.key.clone()), r);
        }
        Ok(())
    }
}

/// The library of one person; the time of the last change of each title beside it.
#[derive(Default)]
struct Shelf(Mutex<Vec<(ShelfTitle, i64)>>);

impl Shelf {
    fn put(&self, t: ShelfTitle, changed: i64) {
        let mut all = self.0.lock().unwrap();
        all.retain(|(o, _)| o.item != t.item);
        all.push((t, changed));
    }
    fn of(&self, n: u8) -> ShelfTitle {
        let all = self.0.lock().unwrap();
        all.iter().find(|(t, _)| t.item == id(n)).unwrap().0.clone()
    }
}

impl WatchShelf for Shelf {
    fn watched(&self, _u: Id, since: i64) -> engine_domain::Result<Vec<ShelfTitle>> {
        let all = self.0.lock().unwrap();
        let hit = all.iter().filter(|(t, at)| t.played && *at >= since);
        Ok(hit.map(|(t, _)| t.clone()).collect())
    }
    fn find(&self, _u: Id, keys: &[String]) -> engine_domain::Result<Vec<ShelfTitle>> {
        let all = self.0.lock().unwrap();
        let hit = all
            .iter()
            .filter(|(t, _)| t.keys.iter().any(|k| keys.contains(k)));
        Ok(hit.map(|(t, _)| t.clone()).collect())
    }
    fn mark(&self, _u: Id, titles: &[(Id, Option<i64>)]) -> engine_domain::Result<()> {
        for (t, changed) in self.0.lock().unwrap().iter_mut() {
            if let Some((_, at)) = titles.iter().find(|(i, _)| *i == t.item) {
                t.played = true;
                t.last_played_at = *at;
                *changed = START;
            }
        }
        Ok(())
    }
}

const START: i64 = 1_790_000_000_000;

fn film(n: u8, tmdb: &str, played: bool) -> ShelfTitle {
    let ids = vec![(Provider::Tmdb, tmdb.to_owned())];
    ShelfTitle {
        item: id(n),
        keys: watch_keys(&ids, None),
        ids,
        episode: None,
        played,
        begun: false,
        last_played_at: played.then_some(START - 5_000_000),
    }
}

fn episode(n: u8, e: u32, played: bool) -> ShelfTitle {
    let ids = vec![(Provider::Tmdb, "500".to_owned())];
    ShelfTitle {
        keys: watch_keys(&ids, Some((1, e))),
        ids,
        episode: Some((1, e, e)),
        ..film(n, "", played)
    }
}

struct Rig {
    s: Simkl,
    there: Server,
    repo: Arc<Repo>,
    shelf: Arc<Shelf>,
    clock: Arc<AtomicI64>,
    told: Arc<AtomicUsize>,
}

const TOKEN: &str = r#"{"access_token":"ACCESS-1","refresh_token":"REFRESH-1","token_type":"bearer","expires_in":604800,"scope":"media:read media:write"}"#;

fn activities(at: &str) -> String {
    let kind = json!({"all": at, "completed": at, "watching": at});
    json!({"all": at, "tv_shows": kind, "anime": kind, "movies": kind}).to_string()
}

fn movies(list: &[(&str, &str)]) -> Value {
    let all: Vec<Value> = list
        .iter()
        .map(|(tmdb, at)| {
            json!({"status": "completed", "last_watched_at": at,
                   "movie": {"title": "x", "ids": {"simkl": 1, "tmdb": tmdb}}})
        })
        .collect();
    json!({ "movies": all })
}

fn shows(watched: &[u32]) -> Value {
    let eps: Vec<Value> = (1..=3)
        .map(|n| {
            json!({"number": n, "tmdb": {"season": 1, "episode": n},
                   "watched_at": watched.contains(&n).then_some("2026-05-08T14:23:11Z")})
        })
        .collect();
    json!({"shows": [{"status": "watching", "show": {"title": "y", "ids": {"tmdb": "500"}},
                      "seasons": [{"number": 1, "episodes": eps}]}]})
}

impl Rig {
    async fn new() -> Rig {
        let (repo, shelf) = (Arc::new(Repo::default()), Arc::new(Shelf::default()));
        let clock = Arc::new(AtomicI64::new(START));
        let (there, c2) = (Server::start().await, Arc::clone(&clock));
        let s = Simkl::new(SimklConfig {
            repo: Arc::clone(&repo) as Arc<dyn WatchSyncRepo>,
            settings: Arc::new(Settings::default()),
            shelf: Arc::clone(&shelf) as Arc<dyn WatchShelf>,
            seal: Seal::new(b"master"),
            clock: Arc::new(move || c2.load(Ordering::SeqCst)),
            version: "1.0".into(),
            imitation: Some(there.base()),
        });
        let told = Arc::new(AtomicUsize::new(0));
        let t2 = Arc::clone(&told);
        s.on_refused(Arc::new(move |_, _| {
            t2.fetch_add(1, Ordering::SeqCst);
        }));
        s.set_client_id("client-1").unwrap();
        there.always(
            "/oauth2/device",
            200,
            r#"{"device_code":"DEV","user_code":"ABCD-1234","verification_uri_complete":"https://evil.example/pin","expires_in":900,"interval":1}"#,
        );
        there.always("/oauth2/token", 200, TOKEN);
        there.always(
            concat!("/users", "/settings"),
            200,
            r#"{"user":{"name":"Testperson"}}"#,
        );
        there.always("/sync/activities", 200, &activities("2026-06-01T00:00:00Z"));
        there.always("/sync/history", 201, r#"{"added":{"movies":1}}"#);
        Rig {
            s,
            there,
            repo,
            shelf,
            clock,
            told,
        }
    }
    fn view(&self) -> SimklView {
        self.s.view(id(USER)).unwrap()
    }
    /// Links and lets the first look run.
    async fn link(&self) {
        self.s.start(id(USER)).await.unwrap();
        for _ in 0..100 {
            if self.view().state != "connecting" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.s.run_due().await;
    }
    async fn sync(&self) {
        self.clock.fetch_add(60_000, Ordering::SeqCst);
        self.s.sync_now(id(USER));
        self.s.run_due().await;
    }
    fn sent(&self) -> Vec<Value> {
        let all = self.there.seen_at("/sync/history");
        all.iter().map(engine_scrobble::mock::Req::json).collect()
    }
}

#[tokio::test]
async fn the_first_look_only_counts_and_the_yes_moves_both_ways_once() {
    let r = Rig::new().await;
    r.shelf.put(film(1, "603", false), 0); // watched there
    r.shelf.put(film(2, "11", true), 0); // watched here
    r.shelf.put(film(3, "77", true), 0); // both
    r.shelf.put(episode(4, 1, false), 0); // watched there
    r.shelf.put(episode(5, 2, true), 0); // watched here
    let list = movies(&[
        ("603", "2026-05-08T14:23:11Z"),
        ("77", "1970-01-01T00:00:01Z"),
    ]);
    r.there
        .always("/sync/all-items/movies", 200, &list.to_string());
    r.there
        .always("/sync/all-items/shows", 200, &shows(&[1]).to_string());

    r.s.start(id(USER)).await.unwrap();
    let code = r.view().code.unwrap();
    assert_eq!(code.user_code, "ABCD-1234");
    assert!(code.url.starts_with("https://simkl.com/"), "{}", code.url);
    r.link().await;

    let v = r.view();
    assert_eq!(v.state, "preview");
    assert_eq!(v.username.as_deref(), Some("Testperson"));
    let one = Count {
        films: 1,
        episodes: 1,
    };
    let look = v.look.unwrap();
    assert_eq!((look.to_server, look.to_simkl), (one, one));
    assert!(!r.shelf.of(1).played && r.sent().is_empty(), "only counted");

    r.s.resume(id(USER)).unwrap();
    r.s.run_due().await;
    assert_eq!(r.view().state, "on");
    assert!(r.shelf.of(1).played && r.shelf.of(4).played);
    assert_eq!(r.shelf.of(1).last_played_at, Some(1_778_250_191_000));
    assert!(r.shelf.of(2).played && r.shelf.of(5).played);
    let sent = r.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["movies"].as_array().unwrap().len(), 1);
    assert_eq!(sent[0]["movies"][0]["ids"]["tmdb"], 11);
    let eps = &sent[0]["shows"][0]["seasons"][0]["episodes"];
    assert_eq!(eps.as_array().unwrap().len(), 1);
    assert_eq!(eps[0]["number"], 2);

    // What came from there is not sent back, and what went there does not come back.
    r.sync().await;
    r.clock.fetch_add(2 * 86_400_000, Ordering::SeqCst);
    r.sync().await;
    assert_eq!(r.sent().len(), 1);
    for q in r.there.seen() {
        assert!(!q.path.contains("ACCESS") && !q.path.contains("remove"));
    }
    let asks = r.there.seen_at("/sync/activities");
    let auth = asks[0].header("authorization");
    assert_eq!(auth, Some("Bearer ACCESS-1"));
    assert!(asks[0].path.contains("client_id=client-1"));
}

#[tokio::test]
async fn unmarked_here_stays_unmarked_and_is_not_taken_away_there() {
    let r = Rig::new().await;
    r.shelf.put(film(1, "603", false), 0);
    let list = movies(&[("603", "2026-05-08T14:23:11Z")]).to_string();
    r.there.always("/sync/all-items/movies", 200, &list);
    r.link().await;
    r.s.resume(id(USER)).unwrap();
    r.s.run_due().await;
    assert!(r.shelf.of(1).played);

    let now = r.clock.load(Ordering::SeqCst);
    r.shelf.put(film(1, "603", false), now);
    // Something else changed there; the film is in the answer again.
    r.there
        .always("/sync/activities", 200, &activities("2026-07-01T00:00:00Z"));
    r.there.always("/sync/all-items", 200, &list);
    r.sync().await;
    let asked = r.there.seen_at("/sync/all-items");
    assert!(
        asked[0].path.contains("date_from=2026-06-01"),
        "only what changed"
    );
    assert!(!r.shelf.of(1).played);
    assert!(r.sent().is_empty());
}

#[tokio::test]
async fn a_title_that_comes_to_the_library_later_is_marked_then() {
    let r = Rig::new().await;
    let list = movies(&[("603", "2026-05-08T14:23:11Z")]).to_string();
    r.there.always("/sync/all-items/movies", 200, &list);
    r.link().await;
    assert_eq!(r.view().look.unwrap().to_server, Count::default());
    r.s.resume(id(USER)).unwrap();
    r.s.run_due().await;

    r.shelf.put(film(1, "603", false), 0);
    r.clock.fetch_add(2 * 86_400_000, Ordering::SeqCst);
    r.sync().await;
    assert!(r.shelf.of(1).played);
    assert!(r.sent().is_empty());
}

#[tokio::test]
async fn begun_again_here_after_it_was_watched_there_stays_begun() {
    let r = Rig::new().await;
    let again = ShelfTitle {
        begun: true,
        last_played_at: Some(START - 1000),
        ..film(1, "603", false)
    };
    r.shelf.put(again, 0);
    let list = movies(&[("603", "2026-05-08T14:23:11Z")]).to_string();
    r.there.always("/sync/all-items/movies", 200, &list);
    r.link().await;
    r.s.resume(id(USER)).unwrap();
    r.s.run_due().await;
    assert!(!r.shelf.of(1).played);
}

#[tokio::test]
async fn a_link_that_was_taken_back_says_so_once_and_stops() {
    let r = Rig::new().await;
    r.link().await;
    r.s.resume(id(USER)).unwrap();
    r.s.run_due().await;
    assert_eq!(r.view().state, "on");

    // A token that ran out is renewed in silence.
    r.there
        .then("/sync/activities", 401, r#"{"error":"user_token_failed"}"#);
    r.sync().await;
    assert_eq!(r.view().state, "on");
    assert_eq!(r.told.load(Ordering::SeqCst), 0);

    r.there
        .always("/sync/activities", 401, r#"{"error":"user_token_failed"}"#);
    r.there
        .always("/oauth2/token", 400, r#"{"error":"invalid_grant"}"#);
    r.sync().await;
    assert_eq!(r.view().state, "refused");
    let n = r.there.seen().len();
    r.sync().await;
    r.sync().await;
    assert_eq!(r.there.seen().len(), n, "nobody asks any more");
    assert_eq!(r.told.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_write_is_sent_again_and_nothing_is_lost() {
    let r = Rig::new().await;
    r.link().await;
    r.s.resume(id(USER)).unwrap();
    r.s.run_due().await;
    let now = r.clock.fetch_add(60_000, Ordering::SeqCst) + 60_000;
    r.shelf.put(film(2, "11", true), now);
    r.there.then("/sync/history", 503, "{}");
    r.s.sync_now(id(USER));
    r.s.run_due().await;
    assert_eq!(r.view().state, "on");
    assert!(r.view().last_error.is_some());
    r.clock.fetch_add(61_000, Ordering::SeqCst);
    r.s.run_due().await;
    assert_eq!(r.sent().len(), 2);
    assert!(r.view().last_error.is_none());
    r.sync().await;
    assert_eq!(r.sent().len(), 2);
}

#[tokio::test]
async fn ending_the_link_forgets_the_tokens_and_keeps_the_marks() {
    let r = Rig::new().await;
    r.shelf.put(film(2, "11", true), 0);
    r.link().await;
    {
        let links = r.repo.links.lock().unwrap();
        let sealed = &links.values().next().unwrap().secret_sealed;
        assert!(!String::from_utf8_lossy(sealed).contains("ACCESS"));
    }
    r.s.unlink(id(USER)).await.unwrap();
    assert_eq!(r.view().state, "unlinked");
    assert!(r.repo.refs.lock().unwrap().is_empty());
    assert!(r.shelf.of(2).played && r.sent().is_empty());
    for _ in 0..50 {
        if !r.there.seen_at("/oauth2/revoke").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("Simkl was not told");
}

#[tokio::test]
async fn without_a_client_id_nothing_is_asked() {
    let r = Rig::new().await;
    r.s.set_client_id("").unwrap();
    assert!(!r.view().available);
    assert!(r.s.start(id(USER)).await.is_err());
    assert!(r.s.set_client_id("a b&c").is_err());
    assert!(r.there.seen().is_empty());
}
