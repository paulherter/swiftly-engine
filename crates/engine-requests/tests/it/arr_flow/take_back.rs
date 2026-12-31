//! An own request taken back: what the service hears of it, and who goes on with it.

use engine_domain::requests::{RequestPerm, RequestRights};
use engine_domain::{NewUser, Policy, UserRepo};

use super::*;

fn person(r: &Rig, name: &str) -> Actor {
    let u = NewUser {
        name: name.into(),
        password_hash: None,
        policy: Policy::default(),
        now: 1,
    };
    let id = UserRepo::create(&r.store, u).unwrap().id;
    let a = Actor { id, admin: false };
    let rights = RequestRights {
        perm: RequestPerm::REQUEST_ALL.union(RequestPerm::AUTO_APPROVE_ALL),
        ..Default::default()
    };
    r.svc.set_rights(&r.admin, Some(id), &rights).unwrap();
    a
}

fn film(tmdb: i64) -> NewRequest {
    NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: tmdb,
        title: format!("Film {tmdb}"),
        ..Default::default()
    }
}
fn show(seasons: &[(u32, u32)]) -> NewRequest {
    NewRequest {
        kind: Some(RequestKind::Tv),
        tmdb_id: 95_396,
        tvdb_id: Some(371_980),
        title: "Show".into(),
        seasons: seasons.to_vec(),
        ..Default::default()
    }
}
fn episode_row(row: i64, id: i64, season: u32, download: &str) -> Value {
    json!({"id": row, "seriesId": id, "seasonNumber": season, "downloadId": download, "size": 100.0, "sizeleft": 40.0, "status": "downloading", "series": {"tvdbId": 371_980}})
}
/// Until the services have heard everything.
async fn told(r: &Rig) {
    while r.svc.call_off().await.unwrap() > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}
fn gone(r: &Rig, id: Id) -> bool {
    matches!(r.svc.get(&r.admin, id), Err(EngineError::NotFound))
}
fn downloads(r: &Rig) -> Vec<String> {
    let w = r.world.lock().unwrap();
    let of = |x: &Value| x["downloadId"].as_str().unwrap().to_owned();
    w.queue.iter().map(of).collect()
}

#[tokio::test]
async fn an_approved_film_is_taken_back_and_radarr_stops() {
    let r = rig();
    let a = person(&r, "ann");
    let q = r.svc.create(&a, film(1)).unwrap();
    assert_eq!(
        q.state,
        RequestState::Approved,
        "approved without a manager"
    );
    r.round().await;
    let n = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().queue = vec![film_row(n, 1, "ours"), film_row(n + 1, 2, "foreign")];
    r.svc.take_back(&a, q.id).await.unwrap();
    assert!(gone(&r, q.id));
    told(&r).await;
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], false);
    assert_eq!(downloads(&r), ["foreign"]);
    // Asked for again, it is looked for again, and nothing late takes that away.
    let again = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    r.round().await;
    assert_eq!(r.state(again.id), RequestState::Processing);
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], true);
    r.svc.take_back(&a, again.id).await.unwrap();
    told(&r).await;
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], false);
}

#[tokio::test]
async fn before_anything_was_sent_no_service_hears_of_it() {
    let r = rig();
    let a = person(&r, "ann");
    let q = r.svc.create(&a, film(1)).unwrap();
    r.svc.take_back(&a, q.id).await.unwrap();
    r.round().await;
    assert!(gone(&r, q.id));
    assert!(r.changes().is_empty(), "{:?}", r.changes());
}

#[tokio::test]
async fn a_film_radarr_was_looking_for_already_goes_on_there() {
    let r = rig();
    let a = person(&r, "ann");
    let n = r
        .world
        .lock()
        .unwrap()
        .add("movie", json!({"tmdbId": 1, "monitored": true}));
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    r.world.lock().unwrap().queue = vec![film_row(n, 1, "by-hand")];
    r.svc.take_back(&a, q.id).await.unwrap();
    told(&r).await;
    assert!(gone(&r, q.id));
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], true);
    assert_eq!(downloads(&r), ["by-hand"]);
}

#[tokio::test]
async fn what_is_here_stays_requested_and_nobody_takes_back_for_others() {
    let r = rig();
    let (a, b) = (person(&r, "ann"), person(&r, "ben"));
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    assert!(r.svc.take_back(&b, q.id).await.is_err());
    r.library_film(1, &[1920]);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
    assert!(matches!(
        r.svc.take_back(&a, q.id).await,
        Err(EngineError::Forbidden)
    ));
    assert_eq!(r.state(q.id), RequestState::Available);
}

#[tokio::test]
async fn a_film_somebody_else_asked_for_too_goes_on_for_that_person() {
    let r = rig();
    let (a, b) = (person(&r, "ann"), person(&r, "ben"));
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    // Nothing new for Ben, but he asked.
    let _ = r.svc.create(&b, film(1));
    let n = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().queue = vec![film_row(n, 1, "ours")];
    r.svc.take_back(&a, q.id).await.unwrap();
    told(&r).await;
    let now = r.get(q.id);
    assert_eq!((now.user_id, now.state), (b.id, RequestState::Processing));
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], true);
    assert_eq!(downloads(&r), ["ours"]);
    // Now it is his alone.
    r.svc.take_back(&b, q.id).await.unwrap();
    told(&r).await;
    assert!(gone(&r, q.id));
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], false);
    assert!(downloads(&r).is_empty());
}

#[tokio::test]
async fn of_a_show_only_the_seasons_nobody_else_wants_stop() {
    let r = rig();
    let (a, b) = (person(&r, "ann"), person(&r, "ben"));
    let mine = r.svc.create(&a, show(&[(1, 2), (2, 2)])).unwrap();
    r.round().await;
    let _ = r.svc.create(&b, show(&[(2, 2)]));
    let n = r.get(mine.id).arr_id.unwrap();
    r.world.lock().unwrap().queue = vec![
        episode_row(1, n, 1, "one"),
        episode_row(2, n, 2, "two"),
        // One download with both seasons.
        episode_row(3, n, 1, "both"),
        episode_row(4, n, 2, "both"),
    ];
    r.svc.take_back(&a, mine.id).await.unwrap();
    told(&r).await;
    let now = r.get(mine.id);
    let seasons: Vec<u32> = now.seasons.iter().map(|s| s.season).collect();
    assert_eq!((now.user_id, seasons), (b.id, vec![2]));
    assert_eq!(downloads(&r), ["two", "both", "both"]);
    let w = r.world.lock().unwrap();
    let on = |n: u32| {
        let l = w.episodes.values().filter(|e| e["seasonNumber"] == n);
        l.map(|e| e["monitored"] == true).collect::<Vec<_>>()
    };
    assert!(on(1).iter().all(|x| !x) && on(2).iter().all(|x| *x));
    assert_eq!(w.series[&n]["monitored"], true);
}

#[tokio::test]
async fn a_show_nobody_wants_any_more_is_not_looked_at_at_all() {
    let r = rig();
    let a = person(&r, "ann");
    let q = r.svc.create(&a, show(&[(1, 2)])).unwrap();
    r.round().await;
    let n = r.get(q.id).arr_id.unwrap();
    r.svc.take_back(&a, q.id).await.unwrap();
    told(&r).await;
    let w = r.world.lock().unwrap();
    assert_eq!(w.series[&n]["monitored"], false);
    assert!(w.episodes.values().all(|e| e["monitored"] == false));
}

#[tokio::test]
async fn a_radarr_that_is_away_hears_of_it_once_it_is_back() {
    let r = rig();
    let a = person(&r, "ann");
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    let n = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().down = true;
    r.svc.take_back(&a, q.id).await.unwrap();
    assert!(gone(&r, q.id));
    assert_eq!(r.svc.call_off().await.unwrap(), 1);
    r.world.lock().unwrap().down = false;
    r.later(3_600_000);
    r.round().await;
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], false);
    assert_eq!(r.svc.call_off().await.unwrap(), 0);
}

#[tokio::test]
async fn a_search_that_is_still_running_cannot_bring_it_back() {
    let r = rig();
    let a = person(&r, "ann");
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    let n = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().commands =
        vec![json!({"name": "MoviesSearch", "status": "started", "body": {"movieIds": [n]}})];
    r.svc.take_back(&a, q.id).await.unwrap();
    assert_eq!(r.svc.call_off().await.unwrap(), 1);
    {
        let mut w = r.world.lock().unwrap();
        w.queue = vec![film_row(n, 1, "late")];
        w.commands.clear();
    }
    told(&r).await;
    assert!(downloads(&r).is_empty());
}

#[tokio::test]
async fn an_add_whose_answer_was_lost_is_called_off_too() {
    let r = rig();
    let a = person(&r, "ann");
    r.world.lock().unwrap().faults.insert(1, Fault::Lost);
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    assert_eq!(r.get(q.id).arr_id, None);
    r.world.lock().unwrap().faults.clear();
    r.svc.take_back(&a, q.id).await.unwrap();
    r.later(3_600_000);
    told(&r).await;
    let w = r.world.lock().unwrap();
    assert_eq!(w.movies.values().next().unwrap()["monitored"], false);
}

/// A server that ends right after the request was deleted: from then on nothing is written any more.
struct Ends(Store);
impl SettingRepo for Ends {
    fn get(&self, key: &str) -> engine_domain::Result<Option<Value>> {
        SettingRepo::get(&self.0, key)
    }
    fn set(&self, key: &str, v: Value, now: i64) -> engine_domain::Result<()> {
        SettingRepo::set(&self.0, key, v, now)
    }
    fn list(&self) -> engine_domain::Result<Vec<(String, Value)>> {
        SettingRepo::list(&self.0)
    }
    fn remove(&self, _: &str) -> engine_domain::Result<()> {
        Err(EngineError::Io("the server ended".into()))
    }
}

#[tokio::test]
async fn a_server_that_ends_right_after_the_delete_still_calls_it_off() {
    let r = rig();
    let a = person(&r, "ann");
    let q = r.svc.create(&a, film(1)).unwrap();
    r.round().await;
    let n = r.get(q.id).arr_id.unwrap();
    let ends = with_settings(&r.store, &r.world, &r.now, Arc::new(Ends(r.store.clone())));
    assert!(ends.take_back(&a, q.id).await.is_err());
    assert!(gone(&r, q.id));
    // The next start.
    told(&r).await;
    assert_eq!(r.world.lock().unwrap().movies[&n]["monitored"], false);
}

/// Who is still to be told that it is here.
fn news(r: &Rig, id: Id) -> Vec<Id> {
    engine_requests::arrived_for(&r.store, &r.get(id)).unwrap()
}

#[tokio::test]
async fn everybody_who_wanted_the_film_is_to_hear_that_it_is_here_once() {
    let r = rig();
    let [a, b, c] = ["ann", "ben", "cem"].map(|n| person(&r, n));
    let q = r.svc.create(&a, film(1)).unwrap().id;
    let _ = r.svc.create(&b, film(1));
    let _ = r.svc.create(&c, film(1));
    // Ann does not want it any more: it is Ben's now, and Cem waits with him.
    r.svc.take_back(&a, q).await.unwrap();
    assert_eq!(r.get(q).user_id, b.id);
    assert_eq!(engine_requests::asked_too(&r.store, q).unwrap(), [c.id]);
    assert!(news(&r, q).is_empty(), "nothing is here yet");
    r.svc.mark_available(&r.admin, q).unwrap();
    assert_eq!(news(&r, q), [c.id]);
    engine_requests::told_too(&r.store, q, &[c.id], 1).unwrap();
    assert!(news(&r, q).is_empty());
    r.svc.delete(&r.admin, q).unwrap();
    assert!(engine_requests::asked_too(&r.store, q).unwrap().is_empty());
}

#[tokio::test]
async fn of_a_show_everybody_hears_of_their_own_seasons() {
    let r = rig();
    let [a, b, c] = ["ann", "ben", "cem"].map(|n| person(&r, n));
    let q = r.svc.create(&a, show(&[(1, 2), (2, 2)])).unwrap();
    let _ = r.svc.create(&b, show(&[(2, 2)]));
    let _ = r.svc.create(&c, show(&[(1, 2), (2, 2)]));
    let with = |here: &[u32]| {
        let mut q = q.clone();
        for s in q.seasons.iter_mut().filter(|s| here.contains(&s.season)) {
            s.state = RequestState::Available;
        }
        engine_requests::arrived_for(&r.store, &q).unwrap()
    };
    assert_eq!(with(&[]), []);
    assert_eq!(with(&[1]), []);
    assert_eq!(with(&[2]), [b.id]);
    assert_eq!(with(&[1, 2]), [b.id, c.id]);
}
