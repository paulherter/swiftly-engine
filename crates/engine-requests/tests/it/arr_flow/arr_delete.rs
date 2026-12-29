//! Deleting with files must never take what nobody wanted gone. The library lies on a real disk here: what the made service
//! deletes really goes, everything else is really still there.

use std::collections::BTreeSet;
use std::path::PathBuf;

use engine_domain::requests::{CleanupRule, CleanupRules};

use super::*;

mod random;

const DAY: i64 = 86_400_000;

pub(super) fn uid() -> Id {
    Id::from_bytes(rand::random())
}
pub(super) fn raw(id: Id) -> Vec<u8> {
    id.as_bytes().to_vec()
}

/// One library folder on the disk; the folder goes with the test.
pub(super) struct Disk {
    pub(super) root: PathBuf,
    library: Id,
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Disk {
    pub(super) fn new(r: &Rig) -> Disk {
        let root = std::env::temp_dir().join(format!("swiftly-arr-delete-{}", uid()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("other.txt"), "x").unwrap();
        let (d, roots) = (
            Disk {
                root: root.clone(),
                library: uid(),
            },
            json!([root]).to_string(),
        );
        let lib = raw(d.library);
        sql(r, move |c| {
            c.execute("INSERT INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'L','movies',?2,0,'idle')", rusqlite::params![lib, roots]).unwrap();
        });
        d
    }

    pub(super) fn item(
        &self,
        r: &Rig,
        kind: &'static str,
        key: &str,
        parent: Option<Id>,
        refs: Value,
    ) -> Id {
        let (id, lib, key) = (uid(), raw(self.library), key.to_owned());
        sql(r, move |c| {
            c.execute("INSERT INTO item(id,library_id,kind,parent_id,logical_key,content_key,title,sort_title,confidence,added_at,modified_at) VALUES (?1,?2,?3,?4,?5,?5,?5,?5,'high',0,0)", rusqlite::params![raw(id), lib, kind, parent.map(raw), key]).unwrap();
            for (p, e) in refs.as_object().unwrap() {
                c.execute(
                    "INSERT INTO provider_ref(item_id,provider,external_id) VALUES (?1,?2,?3)",
                    rusqlite::params![raw(id), p, e.to_string()],
                )
                .unwrap();
            }
        });
        id
    }

    /// A file on the disk and in the library; the answer is its full path.
    pub(super) fn file(&self, r: &Rig, item: Id, path: &str, width: i64) -> String {
        let full = self.root.join(path);
        let dir = full.parent().unwrap().to_owned();
        std::fs::create_dir_all(&dir).unwrap();
        // Every width has its own size, as with real versions.
        std::fs::write(&full, "x".repeat(width as usize)).unwrap();
        let size = width;
        let (lib, d) = (raw(self.library), dir.to_str().unwrap().to_owned());
        let name = full.file_name().unwrap().to_str().unwrap().to_owned();
        sql(r, move |c| {
            c.execute(
                "INSERT OR IGNORE INTO dir(id,library_id,path,seen_at) VALUES (?1,?2,?3,0)",
                rusqlite::params![raw(uid()), lib, d],
            )
            .unwrap();
            let f = raw(uid());
            c.execute("INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) SELECT ?1,id,?3,?5,1,'video',?4 FROM dir WHERE path = ?2", rusqlite::params![f, d, name, raw(item), size]).unwrap();
            c.execute("INSERT INTO media_stream(file_id,idx,kind,width,height) VALUES (?1,0,'video',?2,800)", rusqlite::params![f, width]).unwrap();
        });
        full.to_str().unwrap().to_owned()
    }

    pub(super) fn film(&self, r: &Rig) -> Id {
        self.item(r, "movie", "film-603", None, json!({"tmdb": 603}))
    }

    /// The show with one episode in each of the seasons; the answer is the path per season.
    pub(super) fn show(&self, r: &Rig, seasons: &[u32]) -> Vec<String> {
        let show = self.item(
            r,
            "series",
            "show",
            None,
            json!({"tmdb": 95_396, "tvdb": 371_980}),
        );
        let mut out = Vec::new();
        for &n in seasons {
            let s = self.item(r, "season", &format!("show-{n}"), Some(show), json!({}));
            let e = self.item(r, "episode", &format!("show-{n}-1"), Some(s), json!({}));
            sql(r, move |c| {
                c.execute(
                    "INSERT INTO season(item_id,number) VALUES (?1,?2)",
                    rusqlite::params![raw(s), n],
                )
                .unwrap();
                c.execute(
                    "INSERT INTO episode(item_id,number,season_number) VALUES (?1,1,?2)",
                    rusqlite::params![raw(e), n],
                )
                .unwrap();
            });
            out.push(self.file(r, e, &format!("Show/Season {n}/e1.mkv"), 1920));
        }
        out
    }
}

pub(super) fn sql(r: &Rig, f: impl FnOnce(&rusqlite::Connection) + Send + 'static) {
    r.store
        .db()
        .write_blocking(move |tx| {
            f(tx.conn());
            Ok(())
        })
        .unwrap();
}

/// The seasons the library shows.
fn seasons_here(r: &Rig) -> Vec<u32> {
    let l = r.store.series_seasons(Some(95_396), None).unwrap();
    l.unwrap_or_default().iter().map(|h| h.season).collect()
}

/// The seasons Sonarr has files of.
fn sonarr_files(r: &Rig) -> BTreeSet<u64> {
    let w = r.world.lock().unwrap();
    let of_shows = w.files.iter().filter_map(|f| f["seasonNumber"].as_u64());
    of_shows.collect()
}

/// A show somebody added to Sonarr by hand, number 1, with a file per season.
fn by_hand(r: &Rig, seasons: &[u32]) {
    let mut w = r.world.lock().unwrap();
    let l: Vec<Value> = seasons
        .iter()
        .map(|n| json!({"seasonNumber": n, "monitored": false}))
        .collect();
    let id = w.add(
        "series",
        json!({"tvdbId": 371_980, "title": "Show", "monitored": true, "seasons": l}),
    );
    assert_eq!(id, 1);
    for n in seasons {
        w.import(1, &[(*n, 1)], &episode(*n), How::ByHand);
    }
}

/// A path without a disk behind it.
fn episode(season: u32) -> String {
    format!("/media/Show/Season {season}/e1.mkv")
}

/// Sonarr loads the first episode of each season by itself.
fn loads(r: &Rig, seasons: &[u32]) {
    let mut w = r.world.lock().unwrap();
    for n in seasons {
        w.import(1, &[(*n, 1)], &episode(*n), How::Fetched);
    }
}

/// The same with the files of the disk, season by season.
fn loads_from(r: &Rig, seasons: &[u32], paths: &[String]) {
    let mut w = r.world.lock().unwrap();
    for (n, p) in seasons.iter().zip(paths) {
        w.import(1, &[(*n, 1)], p, How::Fetched);
    }
}

/// Radarr loads the film by itself.
fn film_from(r: &Rig, path: &str) {
    r.world
        .lock()
        .unwrap()
        .import(1, &[(0, 0)], path, How::Fetched);
}

pub(super) fn there(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

fn said<T: std::fmt::Debug>(answer: Result<T, EngineError>) -> String {
    let Err(EngineError::Invalid { message, .. }) = answer else {
        panic!("{answer:?}");
    };
    message
}

fn deletes(r: &Rig) -> Vec<String> {
    let l = r.changes();
    l.into_iter().filter(|c| c.starts_with("DELETE")).collect()
}

fn gone(r: &Rig, q: Id) -> bool {
    matches!(r.svc.get(&r.admin, q), Err(EngineError::NotFound))
}

// ---- 0: what this version releases ----

/// A film that came through the request and was seen to the end since then, with its file on the disk.
async fn a_seen_film(r: &Rig) -> (Disk, Id, String) {
    let start = *r.now.lock().unwrap();
    let q = r.film(603);
    r.round().await;
    let d = Disk::new(r);
    let film = d.film(r);
    let path = d.file(r, film, "Film/film.mkv", 1920);
    film_from(r, &path);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
    watched(r, "film-603", start + 3 * DAY);
    r.later(10 * DAY);
    (d, q.id, path)
}

/// The library only knows a copy of the film in another folder, and that one was seen: the file of the service was not.
#[tokio::test]
async fn a_copy_that_was_seen_says_nothing_about_the_file_of_the_service() {
    let r = rig();
    rule_on(&r);
    let start = *r.now.lock().unwrap();
    let q = r.film(603);
    r.round().await;
    let d = Disk::new(&r);
    let film = d.film(&r);
    let copy = d.file(&r, film, "Copies/film.mkv", 1920);
    let real = d.root.join("Film/film.mkv");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, "x".repeat(1920)).unwrap();
    film_from(&r, real.to_str().unwrap());
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
    watched(&r, "film-603", start + 3 * DAY);
    r.later(10 * DAY);
    let _ = r.svc.run_cleanup().await;
    assert!(real.exists() && there(&copy) && deletes(&r).is_empty());
    // Asked to delete the request with its files: which of the two is meant is not clear.
    assert!(r.svc.delete_with_files(&r.admin, q.id, None).await.is_err());
    assert!(real.exists() && there(&copy));
}

/// Moved from Seerr: what Radarr had before the request is not known, so the rule leaves its files alone, even with both
/// ways of deleting released.
#[tokio::test]
async fn the_rule_never_takes_a_film_that_came_with_a_move() {
    let r = rig();
    rule_on(&r);
    let start = *r.now.lock().unwrap();
    let number = moved::in_radarr(&r, 603);
    let q = moved::moved(&r, r.film(603), None);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(q).arr_id, Some(number));
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film/film.mkv", 1920);
    let film_at = [(0, 0)];
    (r.world.lock().unwrap()).import(number, &film_at, &path, How::Fetched);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q), RequestState::Available);
    watched(&r, "film-603", start + 3 * DAY);
    r.later(10 * DAY);
    assert_eq!(r.svc.run_cleanup().await.unwrap(), Default::default());
    assert!(std::path::Path::new(&path).exists());
    assert!(deletes(&r).is_empty());
}

fn stored(r: &Rig, key: &str) -> Option<Value> {
    use engine_domain::SettingRepo;
    r.store.get(key).unwrap()
}

#[test]
fn this_version_releases_deleting_a_title_and_no_other_way_of_deleting_files() {
    let only = Released {
        after_watching: false,
        with_files: false,
        delete_title: true,
    };
    assert_eq!(engine_requests::RELEASED, only);
}

/// A service as a server builds it: nothing said about what is released.
#[test]
fn a_service_starts_with_what_this_version_releases() {
    let r = rig();
    let plain = bare(&r.store, &r.world, &r.now);
    assert_eq!(plain.released(), engine_requests::RELEASED);
}

#[tokio::test]
async fn a_rule_an_older_version_switched_on_deletes_nothing() {
    let mut r = rig();
    rule_on(&r);
    let (_d, q, path) = a_seen_film(&r).await;
    let was = stored(&r, "requests.cleanup");
    assert!(was.is_some());
    let open = r.svc.clone();
    r.svc = open.clone().with_released(Released {
        after_watching: false,
        with_files: true,
        delete_title: false,
    });
    let asked = r.world.lock().unwrap().asked;
    assert!(r.svc.cleanup_tick().await.unwrap().is_none());
    assert_eq!(r.svc.run_cleanup().await.unwrap(), Default::default());
    let rules = CleanupRules::default();
    let out = |e: EngineError| matches!(e, EngineError::NotFound);
    assert!(out(r.svc.cleanup_due(&r.admin).unwrap_err()));
    assert!(out(r.svc.cleanup_rules_view(&r.admin).unwrap_err()));
    assert!(out(r.svc.set_cleanup_rules(&r.admin, rules).unwrap_err()));
    assert_eq!(r.world.lock().unwrap().asked, asked);
    assert!(std::path::Path::new(&path).exists());
    assert!(r.svc.get(&r.admin, q).is_ok());
    // What was stored stays, and no run was noted.
    assert_eq!(stored(&r, "requests.cleanup"), was);
    assert_eq!(stored(&r, "requests.cleanup_last"), None);
    // Everything was fulfilled: released, the same rule takes the film.
    let run = open.cleanup_tick().await.unwrap().unwrap();
    assert_eq!((run.deleted, run.failed), (1, 0));
    assert!(!std::path::Path::new(&path).exists());
}

#[tokio::test]
async fn deleting_with_files_is_refused_and_only_the_request_can_go() {
    let mut r = rig();
    let (_d, q, path) = a_seen_film(&r).await;
    let open = r.svc.clone();
    r.svc = open.clone().with_released(Released {
        after_watching: true,
        with_files: false,
        delete_title: false,
    });
    let asked = r.world.lock().unwrap().asked;
    for seasons in [None, Some(vec![1])] {
        let why = said(r.svc.delete_with_files(&r.admin, q, seasons).await);
        assert!(why.ends_with("Es wurde nichts gelöscht."), "{why}");
    }
    assert_eq!(
        r.world.lock().unwrap().asked,
        asked,
        "the service was not even asked"
    );
    assert!(std::path::Path::new(&path).exists());
    assert!(r.store.movie_in_library(603).unwrap());
    assert!(r.svc.get(&r.admin, q).is_ok());
    // Only the request goes as ever.
    r.svc.delete(&r.admin, q).unwrap();
    assert!(gone(&r, q));
    assert!(std::path::Path::new(&path).exists());
    assert!(deletes(&r).is_empty());
}

#[tokio::test]
async fn deleting_with_files_works_once_it_is_released() {
    let r = rig();
    let (_d, q, path) = a_seen_film(&r).await;
    let done = r.svc.delete_with_files(&r.admin, q, None).await.unwrap();
    assert!(done.files && done.request);
    assert!(!std::path::Path::new(&path).exists());
    assert!(!r.store.movie_in_library(603).unwrap());
}

// ---- 1: only the files of the seasons that go ----

#[tokio::test]
async fn seasons_somebody_else_put_into_sonarr_stay_though_the_library_does_not_know_them() {
    for others in [&[1, 2, 3][..], &[0][..]] {
        let r = rig();
        let all: Vec<u32> = others.iter().copied().chain([4]).collect();
        by_hand(&r, others);
        let q = r.show(&[(4, 2)]);
        r.round().await;
        assert_eq!(r.get(q.id).arr_id, Some(1));
        loads(&r, &[4]);
        assert_eq!(sonarr_files(&r).len(), all.len());
        r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
        assert!(gone(&r, q.id));
        assert_eq!(
            sonarr_files(&r),
            others.iter().map(|n| u64::from(*n)).collect()
        );
        assert!(r.world.lock().unwrap().series.contains_key(&1));
    }
}

#[tokio::test]
async fn a_failed_request_for_another_season_keeps_the_show_in_sonarr() {
    let r = rig();
    let (first, second) = (r.show(&[(1, 2)]), r.show(&[(2, 2)]));
    r.round().await;
    loads(&r, &[1, 2]);
    failed(&r, first.id);
    r.svc
        .delete_with_files(&r.admin, second.id, None)
        .await
        .unwrap();
    assert_eq!(sonarr_files(&r), [1].into());
    assert!(r.world.lock().unwrap().series.contains_key(&1));
}

#[tokio::test]
async fn a_file_with_an_episode_of_another_season_stays() {
    let r = rig();
    let q = r.show(&[(1, 2), (2, 2)]);
    r.round().await;
    {
        let mut w = r.world.lock().unwrap();
        w.import(1, &[(1, 1)], "/media/Show/Season 1/e1.mkv", How::Fetched);
        // It holds the last episode of season 1 and the first of season 2.
        let both = [(1, 2), (2, 1)];
        w.import(1, &both, "/media/Show/Season 1/e2.mkv", How::Fetched);
    }
    let done = r
        .svc
        .delete_with_files(&r.admin, q.id, Some(vec![1]))
        .await
        .unwrap();
    assert!(done.files && done.kept == 1);
    let w = r.world.lock().unwrap();
    assert_eq!(w.files.len(), 1);
    assert_eq!(w.files[0]["path"], "/media/Show/Season 1/e2.mkv");
}

/// Sonarr knows such a file with its first episode only: the name has to do.
#[tokio::test]
async fn a_file_whose_name_speaks_of_another_season_stays() {
    for name in ["Show - S01E02-S02E01.mkv", "Show 1x02-2x01.mkv"] {
        let r = rig();
        let q = r.show(&[(1, 2), (2, 2)]);
        r.round().await;
        let path = format!("/media/Show/Season 1/{name}");
        {
            let mut w = r.world.lock().unwrap();
            w.import(1, &[(1, 1)], "/media/Show/Season 1/e1.mkv", How::Fetched);
            w.import(1, &[(1, 2)], &path, How::Fetched);
        }
        let done = r
            .svc
            .delete_with_files(&r.admin, q.id, Some(vec![1]))
            .await
            .unwrap();
        assert!(done.files && done.kept == 1, "{name}");
        let w = r.world.lock().unwrap();
        assert_eq!((w.files.len(), &w.files[0]["path"]), (1, &json!(path)));
    }
}

/// The request failed, whatever it holds.
fn failed(r: &Rig, q: Id) {
    let id = raw(q);
    sql(r, move |c| {
        c.execute("UPDATE request SET state = 'failed' WHERE id = ?1", [id])
            .unwrap();
    });
}

// ---- 2: the rule counts only what came through the request and was seen after it ----

/// A mark "played" by hand at `at`: the history knows nothing of it.
fn seen(r: &Rig, key: &'static str, at: i64) {
    let u = raw(r.admin.id);
    sql(r, move |c| {
        c.execute("INSERT OR IGNORE INTO user(id,name,policy,config,created_at) VALUES (?1,'root','{}','{}',0)", [&u]).unwrap();
        c.execute("INSERT OR REPLACE INTO user_item_data(user_id,content_key,played,play_count,position_ms,last_played_at,updated_at) VALUES (?1,?2,1,1,0,?3,?3)", rusqlite::params![u, key, at]).unwrap();
    });
}

/// A play that ended after some minutes at `at`: the title stays "played" from before, with the new date.
fn looked_into(r: &Rig, item: Id, at: i64) {
    seen(r, "film-603", at);
    let u = raw(r.admin.id);
    sql(r, move |c| {
        let e = raw(uid());
        c.execute("INSERT INTO play_event(id,user_id,item_id,kind,position_ms,method,client,device_name,at) VALUES (?1,?2,?3,'stop',1000,'direct','','',?4)", rusqlite::params![e, u, raw(item), at]).unwrap();
        c.execute("INSERT INTO play_event_detail(event_id,watched_ms,completed,title) VALUES (?1,1000,0,'')", [e]).unwrap();
    });
}

/// The admin plays the title with this key to the very end at `at`.
fn watched(r: &Rig, key: &'static str, at: i64) {
    seen(r, key, at);
    let u = raw(r.admin.id);
    sql(r, move |c| {
        let e = raw(uid());
        c.execute("INSERT INTO play_event(id,user_id,item_id,kind,position_ms,method,client,device_name,at) SELECT ?1,?2,id,'stop',1000,'direct','','',?4 FROM item WHERE content_key = ?3", rusqlite::params![e, u, key, at]).unwrap();
        c.execute("INSERT INTO play_event_detail(event_id,watched_ms,completed,title) VALUES (?1,1000,1,'')", [e]).unwrap();
    });
}

fn rule_on(r: &Rig) {
    let on = CleanupRule {
        enabled: true,
        days: 1,
    };
    let rules = CleanupRules { movie: on, tv: on };
    r.svc.set_cleanup_rules(&r.admin, rules).unwrap();
}

async fn nothing_due(r: &Rig, q: Id) {
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    let run = r.svc.run_cleanup().await.unwrap();
    assert_eq!((run.deleted, run.failed), (0, 0));
    assert!(deletes(r).is_empty());
    assert!(r.svc.get(&r.admin, q).is_ok());
}

#[tokio::test]
async fn a_film_seen_before_it_was_asked_for_again_waits_until_it_is_seen_again() {
    let r = rig();
    rule_on(&r);
    let start = *r.now.lock().unwrap();
    seen(&r, "film-603", start - 5 * DAY);
    let q = r.film(603);
    r.round().await;
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film/film.mkv", 1920);
    film_from(&r, &path);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
    r.later(10 * DAY);
    nothing_due(&r, q.id).await;
    // Two minutes of it are not the film.
    looked_into(&r, film, start + 2 * DAY);
    nothing_due(&r, q.id).await;
    // The whole of it is.
    watched(&r, "film-603", start + 3 * DAY);
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 1);
    assert!(gone(&r, q.id) && !std::path::Path::new(&path).exists());
    assert!(!r.store.movie_in_library(603).unwrap());
}

#[tokio::test]
async fn a_film_that_was_there_before_the_request_is_never_taken_by_the_rule() {
    // Radarr had its file (the library did not know it yet), or the file is older than the request.
    for in_radarr in [true, false] {
        let r = rig();
        rule_on(&r);
        if in_radarr {
            let mut w = r.world.lock().unwrap();
            let id = w.add("movie", json!({"tmdbId": 603, "monitored": true}));
            w.import(id, &[(0, 0)], "/media/Film/film.mkv", How::ByHand);
        }
        let q = r.film(603);
        r.round().await;
        assert_eq!(r.get(q.id).arr_id, Some(1));
        let start = *r.now.lock().unwrap();
        let d = Disk::new(&r);
        let film = d.film(&r);
        d.file(&r, film, "Film/film.mkv", 1920);
        let born = start + if in_radarr { DAY } else { -DAY };
        sql(&r, move |c| {
            c.execute("UPDATE file SET created_ms = ?1", [born])
                .unwrap();
        });
        r.svc.evaluate_open().unwrap();
        watched(&r, "film-603", start + 2 * DAY);
        r.later(10 * DAY);
        nothing_due(&r, q.id).await;
    }
}

#[tokio::test]
async fn a_season_sonarr_had_before_the_request_is_never_taken_by_the_rule() {
    for had in [true, false] {
        let r = rig();
        rule_on(&r);
        by_hand(&r, if had { &[1] } else { &[] });
        let q = r.show(&[(1, 1)]);
        r.round().await;
        let d = Disk::new(&r);
        let paths = d.show(&r, &[1]);
        if !had {
            loads_from(&r, &[1], &paths);
        }
        r.svc.evaluate_open().unwrap();
        assert_eq!(r.state(q.id), RequestState::Available);
        let start = *r.now.lock().unwrap();
        watched(&r, "show-1-1", start + DAY);
        r.later(10 * DAY);
        if had {
            nothing_due(&r, q.id).await;
        } else {
            assert_eq!(r.svc.cleanup_due(&r.admin).unwrap().len(), 1);
            assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 1);
            assert!(!there(&paths[0]));
        }
    }
}

// ---- 3: never sent, nothing of ours ----

#[tokio::test]
async fn a_request_that_was_never_sent_goes_alone_and_the_library_stays() {
    // A film that is there, asked for in 4K.
    let r = rig();
    let d = Disk::new(&r);
    let film = d.film(&r);
    d.file(&r, film, "Film/film.mkv", 1920);
    let q = r.approved(NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: 603,
        is_4k: true,
        title: "Film".into(),
        ..Default::default()
    });
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(gone(&r, q.id));
    assert!(r.store.movie_in_library(603).unwrap());
    // Radarr turned the wish for 4K down.
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    r.world.lock().unwrap().faults = [(603, Fault::Status(400))].into();
    let q = r.approved(NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: 603,
        is_4k: true,
        title: "Film".into(),
        ..Default::default()
    });
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Failed);
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(gone(&r, q.id) && deletes(&r).is_empty());
    assert!(r.store.movie_in_library(603).unwrap());
    // A film that was there when it was asked for.
    let q = r.film(603);
    assert_eq!(r.state(q.id), RequestState::Available);
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(gone(&r, q.id));
    assert!(r.store.movie_in_library(603).unwrap());
    // A show, whole or one season of it.
    for seasons in [None, Some(vec![1])] {
        let r = rig();
        let d = Disk::new(&r);
        d.show(&r, &[1, 2]);
        let q = r.show(&[(1, 2), (2, 2)]);
        r.svc
            .delete_with_files(&r.admin, q.id, seasons.clone())
            .await
            .unwrap();
        assert_eq!(gone(&r, q.id), seasons.is_none());
        assert_eq!(seasons_here(&r), [1, 2]);
        assert!(r.changes().is_empty());
    }
}

// ---- 4: the library loses only what is really gone ----

/// A second Radarr for 4K at an address of its own.
fn second_radarr(r: &Rig) -> Shared {
    let uhd = Shared::default();
    uhd.lock().unwrap().key = KEY.into();
    let url = "http://192.168.1.7:7878".to_owned();
    r.world
        .lock()
        .unwrap()
        .at
        .insert(url.clone(), Arc::clone(&uhd));
    let i = ArrInput {
        url,
        ..input(ArrKind::Radarr, true, KEY)
    };
    r.svc.arr_create(&r.admin, i).unwrap();
    uhd
}

fn wish(r: &Rig, is_4k: bool) -> Request {
    r.approved(NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: 603,
        is_4k,
        title: "Film".into(),
        ..Default::default()
    })
}

#[tokio::test]
async fn deleting_one_version_with_its_files_keeps_the_other_in_the_library() {
    for drop_4k in [true, false] {
        let r = rig();
        let other = second_radarr(&r);
        let (hd, uhd) = (wish(&r, false), wish(&r, true));
        r.round().await;
        let d = Disk::new(&r);
        let film = d.film(&r);
        let files = [
            d.file(&r, film, "hd/film.mkv", 1920),
            d.file(&r, film, "uhd/film.mkv", 3840),
        ];
        film_from(&r, &files[0]);
        other
            .lock()
            .unwrap()
            .import(1, &[(0, 0)], &files[1], How::Fetched);
        r.svc.evaluate_open().unwrap();
        let (goes, stays) = if drop_4k { (uhd, hd) } else { (hd, uhd) };
        r.svc
            .delete_with_files(&r.admin, goes.id, None)
            .await
            .unwrap();
        assert!(r.store.movie_in_library(603).unwrap(), "4K goes: {drop_4k}");
        assert_eq!(r.store.movie_in_4k(603).unwrap(), !drop_4k);
        assert_eq!([there(&files[0]), there(&files[1])], [drop_4k, !drop_4k]);
        assert_eq!(r.state(stays.id), RequestState::Available);
    }
}

#[tokio::test]
async fn a_copy_in_another_folder_stays_in_the_library() {
    let r = rig();
    let d = Disk::new(&r);
    let q = r.show(&[(1, 2)]);
    r.round().await;
    let mut paths = d.show(&r, &[1]);
    let ep: Id = r
        .store
        .db()
        .read_blocking(|c| {
            let id: Vec<u8> = c
                .query_row("SELECT id FROM item WHERE kind = 'episode'", [], |x| {
                    x.get(0)
                })
                .unwrap();
            Ok(Id::from_bytes(id.try_into().unwrap()))
        })
        .unwrap();
    let copy = d.file(&r, ep, "Copies/e1.mkv", 1920);
    loads_from(&r, &[1], &paths);
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(!std::path::Path::new(&paths.remove(0)).exists());
    assert!(std::path::Path::new(&copy).exists());
    assert_eq!(seasons_here(&r), [1]);
}

#[tokio::test]
async fn a_disk_that_is_away_proves_nothing_and_a_late_delete_is_waited_for() {
    for away in [true, false] {
        let r = rig();
        let q = r.film(603);
        r.round().await;
        let d = Disk::new(&r);
        let film = d.film(&r);
        let path = d.file(&r, film, "Film/film.mkv", 1920);
        film_from(&r, &path);
        if away {
            std::fs::remove_file(&path).unwrap();
            std::fs::remove_dir(d.root.join("Film")).unwrap();
            std::fs::remove_file(d.root.join("other.txt")).unwrap();
        } else {
            r.world.lock().unwrap().late = true;
        }
        r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
        assert_eq!(r.store.movie_in_library(603).unwrap(), away);
    }
}

#[tokio::test]
async fn single_seasons_leave_the_library_one_by_one() {
    let r = rig();
    let q = r.show(&[(1, 2), (2, 2)]);
    r.round().await;
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 2]);
    loads_from(&r, &[1, 2], &paths);
    let one = Some(vec![1]);
    r.svc.delete_with_files(&r.admin, q.id, one).await.unwrap();
    assert_eq!(seasons_here(&r), [2]);
    assert!(std::path::Path::new(&paths[1]).exists());
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(gone(&r, q.id) && seasons_here(&r).is_empty());
    let left: i64 = r
        .store
        .db()
        .read_blocking(|c| {
            let live = "SELECT COUNT(*) FROM item WHERE missing_since IS NULL";
            Ok(c.query_row(live, [], |x| x.get(0)).unwrap())
        })
        .unwrap();
    assert_eq!(left, 0, "the show itself goes with its last episode");
}

#[tokio::test]
async fn a_list_of_files_that_makes_no_sense_deletes_nothing() {
    let good = |n: u32| json!({"id": 10 + n, "seriesId": 1, "seasonNumber": n, "path": episode(n), "size": 4, "dateAdded": WHEN});
    let without = |k: &str| {
        let mut f = good(1);
        f.as_object_mut().unwrap().remove(k);
        json!([f, good(2)])
    };
    let with = |k: &str, v: Value| {
        let mut f = good(1);
        f[k] = v;
        json!([f, good(2)])
    };
    for list in [
        json!({}),
        json!(null),
        json!([]),
        // An episode names a file that is not in it.
        json!([good(1)]),
        json!([good(1), good(1), good(2)]),
        without("id"),
        without("seriesId"),
        without("seasonNumber"),
        without("path"),
        without("size"),
        with("seriesId", json!(2)),
        with("seasonNumber", json!(2)),
        with("size", json!(0)),
        with("path", json!(episode(2))),
        with("path", json!("/media/Other/Season 1/e1.mkv")),
        with("path", json!("/media/Show/../Other/e1.mkv")),
        with("path", json!("/media/Show")),
        with("path", json!("Season 1/e1.mkv")),
    ] {
        for seasons in [None, Some(vec![1])] {
            let r = rig();
            let q = r.show(&[(1, 2), (2, 2)]);
            r.round().await;
            let d = Disk::new(&r);
            d.show(&r, &[1, 2]);
            loads(&r, &[1, 2]);
            r.world.lock().unwrap().file_list = Some(list.clone());
            let answer = r.svc.delete_with_files(&r.admin, q.id, seasons).await;
            assert!(said(answer).contains("nichts gelöscht"), "{list}");
            assert!(deletes(&r).is_empty(), "{list}");
            assert_eq!(seasons_here(&r), [1, 2]);
            assert_eq!(r.get(q.id).seasons.len(), 2);
        }
    }
}

// Sonarr counts episodes, not files: one file with two episodes is no contradiction.
#[tokio::test]
async fn a_double_episode_is_deleted_like_any_other() {
    let r = rig();
    let q = r.show(&[(1, 2)]);
    r.round().await;
    r.world
        .lock()
        .unwrap()
        .import(1, &[(1, 1), (1, 2)], &episode(1), How::Fetched);
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(gone(&r, q.id) && sonarr_files(&r).is_empty());
}

// Whatever the service refuses, the library of a show stays as it was, too.
#[tokio::test]
async fn a_refused_delete_leaves_the_seasons_in_the_library() {
    for seasons in [None, Some(vec![1])] {
        let r = rig();
        let q = r.show(&[(1, 2), (2, 2)]);
        r.round().await;
        let d = Disk::new(&r);
        d.show(&r, &[1, 2]);
        r.world.lock().unwrap().series.get_mut(&1).unwrap()["tvdbId"] = json!(77);
        said(r.svc.delete_with_files(&r.admin, q.id, seasons).await);
        assert_eq!(seasons_here(&r), [1, 2]);
        assert!(deletes(&r).is_empty());
    }
}

// ---- 5: the answer to the delete gets lost ----

// The answer is lost, but the file is read back as gone: that is an answer, too.
#[tokio::test]
async fn a_lost_answer_is_found_out_by_looking_again() {
    let r = rig();
    let (_d, q, path) = a_seen_film(&r).await;
    r.world.lock().unwrap().lost_deletes = true;
    let done = r.svc.delete_with_files(&r.admin, q, None).await.unwrap();
    assert!(done.files && gone(&r, q) && !there(&path));
    assert!(!r.store.movie_in_library(603).unwrap());
}

#[tokio::test]
async fn a_delete_whose_answer_was_lost_is_finished_by_the_next_try() {
    for show in [false, true] {
        let r = rig();
        let q = if show { r.show(&[(1, 2)]) } else { r.film(603) };
        r.round().await;
        let d = Disk::new(&r);
        if show {
            let paths = d.show(&r, &[1]);
            loads_from(&r, &[1], &paths);
        } else {
            let film = d.film(&r);
            film_from(&r, &d.file(&r, film, "Film/film.mkv", 1920));
        }
        {
            let mut w = r.world.lock().unwrap();
            (w.lost_deletes, w.dies) = (true, true);
        }
        let first = said(r.svc.delete_with_files(&r.admin, q.id, None).await);
        assert!(!first.contains("nichts gelöscht"), "{first}");
        assert!(r.svc.get(&r.admin, q.id).is_ok());
        // Nothing goes on by itself, also not after a restart of the engine: somebody has to ask again.
        r.world.lock().unwrap().down = false;
        let again = use_cases(&r.store, &r.world, &r.now);
        again.dispatch_approved().await.unwrap();
        again.cleanup_tick().await.unwrap();
        assert!(r.svc.get(&r.admin, q.id).is_ok());
        again.delete_with_files(&r.admin, q.id, None).await.unwrap();
        assert!(gone(&r, q.id));
        assert_eq!(deletes(&r).len(), 1);
        assert!(!r.store.movie_in_library(603).unwrap() && seasons_here(&r).is_empty());
    }
}

// A refusal before the delete leaves no order behind that a later "unknown title" would fulfil.
#[tokio::test]
async fn a_title_that_went_without_us_is_not_taken_for_our_delete() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    r.world.lock().unwrap().movies.get_mut(&1).unwrap()["tmdbId"] = json!(77);
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    r.world.lock().unwrap().movies.clear();
    let m = said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    assert!(m.contains("kennt diesen Titel nicht mehr"), "{m}");
    assert!(r.svc.get(&r.admin, q.id).is_ok());
}

// The delete was ordered, but Radarr has the title under another number now: that one was not meant.
#[tokio::test]
async fn an_order_does_not_count_as_done_while_radarr_still_has_the_title() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    film_from(&r, "/media/Film/film.mkv");
    r.world.lock().unwrap().broken = Some(("DELETE /moviefile/11", 500));
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    {
        let mut w = r.world.lock().unwrap();
        w.broken = None;
        let mut film = w.movies.remove(&1).unwrap();
        film["id"] = json!(9);
        w.movies.insert(9, film);
    }
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    assert!(r.svc.get(&r.admin, q.id).is_ok());
    assert!(r.world.lock().unwrap().movies.contains_key(&9));
}

// ---- 6: a season is deleted only once nothing fetches it again ----

#[tokio::test]
async fn a_season_is_unwatched_first_and_the_answer_says_what_happened() {
    for (call, unwatched) in [
        ("PUT /series/1", false),
        ("PUT /episode/monitor", false),
        ("DELETE /episodefile/11", true),
    ] {
        let r = rig();
        let q = r.show(&[(1, 2), (2, 2)]);
        r.round().await;
        loads(&r, &[1, 2]);
        r.world.lock().unwrap().broken = Some((call, 500));
        let one = || Some(vec![1]);
        let m = said(r.svc.delete_with_files(&r.admin, q.id, one()).await);
        assert_eq!(sonarr_files(&r), [1, 2].into(), "{call}");
        assert_eq!(m.contains("nichts gelöscht"), !unwatched, "{call}: {m}");
        assert_eq!(r.get(q.id).seasons.len(), 2);
        let watched = |n: u32| {
            let w = r.world.lock().unwrap();
            w.episodes
                .values()
                .filter(|e| e["seasonNumber"] == n)
                .all(|e| e["monitored"] == true)
        };
        assert_eq!(watched(1), !unwatched, "{call}");
        r.world.lock().unwrap().broken = None;
        r.svc
            .delete_with_files(&r.admin, q.id, one())
            .await
            .unwrap();
        assert_eq!(sonarr_files(&r), [2].into(), "{call}");
        assert!(!watched(1) && watched(2), "{call}");
        assert_eq!(r.get(q.id).seasons.len(), 1);
    }
}

// ---- 7: one at a time per title ----

#[tokio::test]
async fn after_a_delete_with_files_during_the_send_radarr_looks_for_nothing() {
    let r = rig();
    let q = r.film(603);
    r.world.lock().unwrap().faults = [(603, Fault::Slow)].into();
    let send = async {
        let _ = r.svc.dispatch(q.id).await;
    };
    let delete = async {
        while r.world.lock().unwrap().movies.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    };
    tokio::join!(send, delete);
    assert!(gone(&r, q.id));
    assert_eq!(r.world.lock().unwrap().movies[&1]["monitored"], false);
}

#[tokio::test]
async fn two_deletes_of_one_title_at_once_ask_the_service_once() {
    let r = rig();
    let (a, b) = (r.show(&[(1, 2)]), r.show(&[(2, 2)]));
    r.round().await;
    loads(&r, &[1, 2]);
    let same = r.svc.delete_with_files(&r.admin, a.id, None);
    let other = r.svc.delete_with_files(&r.admin, a.id, None);
    let (x, y) = tokio::join!(same, other);
    assert!(x.is_ok() && matches!(y, Err(EngineError::NotFound)));
    assert_eq!(deletes(&r), ["DELETE /episodefile/11"]);
    assert_eq!(sonarr_files(&r), [2].into());
    assert!(r.svc.get(&r.admin, b.id).is_ok());
}

// ---- 8: a number counts only at the address that gave it ----

#[tokio::test]
async fn after_a_new_address_nothing_is_deleted_until_the_title_was_sent_there() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    let d = Disk::new(&r);
    let film = d.film(&r);
    let path = d.file(&r, film, "Film/film.mkv", 1920);
    film_from(&r, &path);
    r.svc.evaluate_open().unwrap();
    let radarr = r.service(ArrKind::Radarr);
    let at = |url: &str| {
        let i = ArrInput {
            url: url.into(),
            ..input(ArrKind::Radarr, false, KEY)
        };
        r.svc.arr_update(&r.admin, radarr, i).unwrap();
    };
    // The other Radarr has the same film under the same number.
    at("http://192.168.1.6:7878");
    let m = said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    assert!(
        m.contains("Adresse") && m.contains("nichts gelöscht"),
        "{m}"
    );
    assert!(deletes(&r).is_empty() && r.store.movie_in_library(603).unwrap());
    // Sent there again, the number is the right one.
    r.svc.mark_unavailable(&r.admin, q.id).unwrap();
    r.round().await;
    assert_eq!(r.get(q.id).arr_id, Some(1));
    // What it had by then is not ours. It fetches another version later.
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    r.world.lock().unwrap().files.clear();
    r.svc.mark_unavailable(&r.admin, q.id).unwrap();
    r.round().await;
    film_from(&r, &path);
    // Back at the old address it is not, and forth again it is.
    at("http://192.168.1.5:7878");
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    at("http://192.168.1.6:7878");
    r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
    assert!(gone(&r, q.id));
    assert_eq!(deletes(&r).len(), 1);
}

// Requests sent before the engine kept the address: the change itself notes the old one.
#[tokio::test]
async fn an_old_request_without_a_note_is_held_back_after_a_new_address_too() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    sql(&r, |c| {
        c.execute("DELETE FROM setting WHERE key LIKE 'requests.sent.%'", [])
            .unwrap();
    });
    let i = ArrInput {
        url: "http://192.168.1.6:7878".into(),
        ..input(ArrKind::Radarr, false, KEY)
    };
    let radarr = r.service(ArrKind::Radarr);
    r.svc.arr_update(&r.admin, radarr, i).unwrap();
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    assert!(deletes(&r).is_empty());
}

// ---- 9: what the second review found ----

fn play_history_gone(r: &Rig) {
    sql(r, |c| {
        c.execute_batch("DELETE FROM play_event_detail; DELETE FROM play_event;")
            .unwrap();
    });
}

// History off or cleared, or "played" set by hand: nobody has proven that the film was seen.
#[tokio::test]
async fn without_a_finished_play_in_the_history_the_rule_waits() {
    let r = rig();
    rule_on(&r);
    let (_d, q, path) = a_seen_film(&r).await;
    assert_eq!(r.svc.cleanup_due(&r.admin).unwrap().len(), 1);
    play_history_gone(&r);
    nothing_due(&r, q).await;
    assert!(there(&path));
}

// The first request failed, somebody asked again and has the film now.
#[tokio::test]
async fn files_another_request_holds_stay_and_only_the_request_goes() {
    for film in [true, false] {
        for state in ["pending", "approved", "processing", "available", "failed"] {
            let r = rig();
            let a = if film { r.film(603) } else { r.show(&[(1, 2)]) };
            r.round().await;
            failed(&r, a.id);
            let b = if film {
                r.film(603)
            } else {
                r.show(&[(1, 2), (2, 2)])
            };
            r.round().await;
            if film {
                film_from(&r, "/media/Film/film.mkv");
            } else {
                loads(&r, &[1]);
            }
            let id = raw(b.id);
            sql(&r, move |c| {
                c.execute(
                    "UPDATE request SET state = ?2 WHERE id = ?1",
                    rusqlite::params![id, state],
                )
                .unwrap();
            });
            // One season alone is no way round it.
            let seasons = (!film).then(|| vec![1]);
            let done = r
                .svc
                .delete_with_files(&r.admin, a.id, seasons)
                .await
                .unwrap();
            assert_eq!(
                (done.files, done.kept, done.request),
                (false, 1, true),
                "{film} {state}"
            );
            assert!(deletes(&r).is_empty(), "{film} {state}");
            assert_eq!(r.world.lock().unwrap().files.len(), 1);
            assert!(r.svc.get(&r.admin, b.id).is_ok());
        }
    }
}

// A declined request holds nothing.
#[tokio::test]
async fn a_declined_request_holds_no_files() {
    let r = rig();
    let a = r.film(603);
    r.round().await;
    film_from(&r, "/media/Film/film.mkv");
    failed(&r, a.id);
    let b = r.film(603);
    let id = raw(b.id);
    sql(&r, move |c| {
        c.execute("UPDATE request SET state = 'declined' WHERE id = ?1", [id])
            .unwrap();
    });
    assert!(
        r.svc
            .delete_with_files(&r.admin, a.id, None)
            .await
            .unwrap()
            .files
    );
}

// Two connections, HD and 4K, to one and the same Radarr: one entry, one file, two requests.
#[tokio::test]
async fn two_connections_to_one_radarr_share_the_entry() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    let (hd, uhd) = (wish(&r, false), wish(&r, true));
    r.round().await;
    film_from(&r, "/media/Film/film.mkv");
    for q in [hd.id, uhd.id] {
        assert_eq!(r.get(q).arr_id, Some(1));
    }
    let done = r
        .svc
        .delete_with_files(&r.admin, hd.id, None)
        .await
        .unwrap();
    assert_eq!((done.files, done.kept), (false, 1));
    assert!(deletes(&r).is_empty());
    assert_eq!(r.world.lock().unwrap().movies[&1]["monitored"], true);
    // The last one takes the file with it.
    assert!(
        r.svc
            .delete_with_files(&r.admin, uhd.id, None)
            .await
            .unwrap()
            .files
    );
}

// Two services write into the same title folder.
#[tokio::test]
async fn in_a_shared_folder_only_the_own_file_goes() {
    let r = rig();
    let other = second_radarr(&r);
    let (hd, _uhd) = (wish(&r, false), wish(&r, true));
    r.round().await;
    let d = Disk::new(&r);
    let film = d.film(&r);
    let mine = d.file(&r, film, "Film/film-hd.mkv", 1920);
    let theirs = d.file(&r, film, "Film/film-4k.mkv", 3840);
    let extra = d.root.join("Film/poster.jpg");
    std::fs::write(&extra, "x").unwrap();
    film_from(&r, &mine);
    other
        .lock()
        .unwrap()
        .import(1, &[(0, 0)], &theirs, How::Fetched);
    r.svc
        .delete_with_files(&r.admin, hd.id, None)
        .await
        .unwrap();
    assert!(!there(&mine) && there(&theirs) && extra.exists());
    assert!(r.store.movie_in_4k(603).unwrap());
}

// The other service has the very same file, sees it under another folder, or does not say.
#[tokio::test]
async fn a_file_another_service_may_have_too_stays() {
    for how in [
        "same path",
        "other mount",
        "no path",
        "no size",
        "no answer",
        "away",
        "nonsense",
    ] {
        let r = rig();
        let other = second_radarr(&r);
        let q = wish(&r, false);
        r.round().await;
        film_from(&r, "/media/Film/film.mkv");
        {
            let mut w = other.lock().unwrap();
            let id = w.add("movie", json!({"tmdbId": 603, "monitored": true}));
            let path = if how == "other mount" {
                "/data/x/Film/Film.mkv"
            } else {
                "/media/Film/film.mkv"
            };
            w.import(id, &[(0, 0)], path, How::Fetched);
            match how {
                "no path" => drop(w.files[0].as_object_mut().unwrap().remove("path")),
                "no size" => drop(w.files[0].as_object_mut().unwrap().remove("size")),
                "no answer" => w.broken = Some(("GET /moviefile", 500)),
                "away" => w.down = true,
                "nonsense" => w.file_list = Some(json!({"files": []})),
                _ => {}
            }
        }
        assert!(
            said(r.svc.delete_with_files(&r.admin, q.id, None).await).contains("nichts gelöscht"),
            "{how}"
        );
        assert!(
            deletes(&r).is_empty() && deletes_at(&other).is_empty(),
            "{how}"
        );
        assert!(r.svc.get(&r.admin, q.id).is_ok());
    }
}

fn deletes_at(w: &Shared) -> Vec<String> {
    let l = w.lock().unwrap().changes.clone();
    l.into_iter().filter(|c| c.starts_with("DELETE")).collect()
}

// An episode came in since the last one was watched: nobody has seen it, the library may not even know it.
#[tokio::test]
async fn the_rule_takes_no_episode_nobody_has_seen() {
    for known in [true, false] {
        let r = rig();
        rule_on(&r);
        let q = r.show(&[(1, 2)]);
        r.round().await;
        let d = Disk::new(&r);
        let paths = d.show(&r, &[1]);
        loads_from(&r, &[1], &paths);
        r.svc.evaluate_open().unwrap();
        r.svc.mark_available(&r.admin, q.id).unwrap();
        watched(&r, "show-1-1", *r.now.lock().unwrap() + DAY);
        r.later(10 * DAY);
        assert_eq!(r.svc.cleanup_due(&r.admin).unwrap().len(), 1);
        let new = if known {
            let season = item_with(&r, "show-1");
            let e = d.item(&r, "episode", "show-1-2", Some(season), json!({}));
            sql(&r, move |c| {
                c.execute(
                    "INSERT INTO episode(item_id,number,season_number) VALUES (?1,2,1)",
                    [raw(e)],
                )
                .unwrap();
            });
            d.file(&r, e, "Show/Season 1/e2.mkv", 1921)
        } else {
            let p = d.root.join("Show/Season 1/e2.mkv");
            std::fs::write(&p, "new").unwrap();
            p.to_str().unwrap().to_owned()
        };
        r.world
            .lock()
            .unwrap()
            .import(1, &[(1, 2)], &new, How::Fetched);
        assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
        assert!(there(&paths[0]) && there(&new) && deletes(&r).is_empty());
        assert!(r.svc.get(&r.admin, q.id).is_ok());
    }
}

fn item_with(r: &Rig, key: &'static str) -> Id {
    r.store
        .db()
        .read_blocking(move |c| {
            let id: Vec<u8> = c
                .query_row("SELECT id FROM item WHERE content_key = ?1", [key], |x| {
                    x.get(0)
                })
                .unwrap();
            Ok(Id::from_bytes(id.try_into().unwrap()))
        })
        .unwrap()
}

// "Only the request" while its files are looked at: either it is gone and nothing goes, or it has to wait.
#[tokio::test]
async fn a_request_taken_back_meanwhile_keeps_its_files() {
    let mut r = rig();
    let (_d, q, path) = a_seen_film(&r).await;
    let (tx, rx) = std::sync::mpsc::channel();
    let (svc, admin) = (r.svc.clone(), r.admin);
    r.world.lock().unwrap().after_quiet = Some(Box::new(move |_| {
        tx.send(svc.delete(&admin, q)).unwrap();
    }));
    r.svc.delete_with_files(&r.admin, q, None).await.unwrap();
    assert!(said(rx.recv().unwrap()).contains("gerade gelöscht"));
    assert!(gone(&r, q) && !there(&path));

    // Taken back before the first look: nothing is there to be decided.
    r = rig();
    rule_on(&r);
    let (_d, q, path) = a_seen_film(&r).await;
    r.svc.delete(&r.admin, q).unwrap();
    assert!(matches!(
        r.svc.delete_with_files(&r.admin, q, None).await,
        Err(EngineError::NotFound)
    ));
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
    assert!(there(&path));
}

// A season on somebody's favourites, or a collection with the title, protects like the title itself.
#[tokio::test]
async fn a_favourite_season_and_a_favourite_collection_protect_too() {
    for key in ["show", "show-1", "show-2", "show-1-1", "best of"] {
        let r = rig();
        rule_on(&r);
        let q = r.show(&[(1, 2)]);
        r.round().await;
        let d = Disk::new(&r);
        let paths = d.show(&r, &[1, 2]);
        loads_from(&r, &[1], &paths);
        r.svc.evaluate_open().unwrap();
        r.svc.mark_available(&r.admin, q.id).unwrap();
        watched(&r, "show-1-1", *r.now.lock().unwrap() + DAY);
        r.later(10 * DAY);
        assert_eq!(r.svc.cleanup_due(&r.admin).unwrap().len(), 1);
        if key == "best of" {
            let (c1, s) = (
                d.item(&r, "collection", key, None, json!({})),
                item_with(&r, "show"),
            );
            sql(&r, move |c| {
                c.execute(
                    "INSERT INTO collection(item_id,source) VALUES (?1,'user')",
                    [raw(c1)],
                )
                .unwrap();
                c.execute(
                    "INSERT INTO collection_item(collection_id,item_id,ord) VALUES (?1,?2,0)",
                    [raw(c1), raw(s)],
                )
                .unwrap();
            });
        }
        sql(&r, move |c| {
            let u = raw(Id::from_bytes([9; 16]));
            c.execute("INSERT INTO user(id,name,policy,config,created_at) VALUES (?1,'other','{}','{}',0)", [&u]).unwrap();
            c.execute("INSERT INTO user_item_data(user_id,content_key,played,play_count,position_ms,is_favorite,updated_at) VALUES (?1,?2,0,0,0,1,0)", rusqlite::params![u, key]).unwrap();
        });
        assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty(), "{key}");
        assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
        assert!(there(&paths[0]));
    }
}

// Two requests for one show, both watched: they go together, the files once.
#[tokio::test]
async fn requests_that_go_together_do_not_hold_each_other() {
    let r = rig();
    rule_on(&r);
    let (a, b) = (r.show(&[(1, 2)]), r.show(&[(2, 2)]));
    r.round().await;
    let d = Disk::new(&r);
    let paths = d.show(&r, &[1, 2]);
    loads_from(&r, &[1, 2], &paths);
    r.svc.evaluate_open().unwrap();
    for q in [a.id, b.id] {
        r.svc.mark_available(&r.admin, q).unwrap();
    }
    for key in ["show-1-1", "show-2-1"] {
        watched(&r, key, *r.now.lock().unwrap() + DAY);
    }
    r.later(10 * DAY);
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 1);
    assert!(gone(&r, a.id) && gone(&r, b.id));
    assert!(!there(&paths[0]) && !there(&paths[1]));
}

// A drive of its own inside the library folder is away: what was on it is not gone.
#[tokio::test]
async fn a_folder_that_was_changed_for_another_proves_nothing() {
    for swap in ["other folder", "file still there", "gone"] {
        let r = rig();
        let q = r.film(603);
        r.round().await;
        let d = Disk::new(&r);
        let film = d.film(&r);
        let path = d.file(&r, film, "4k/Film/film.mkv", 1920);
        film_from(&r, &path);
        let (drive, away) = (d.root.join("4k"), d.root.join("4k-away"));
        {
            let mut w = r.world.lock().unwrap();
            // The service says it is done, but the disk says something else.
            w.on_delete = Some(Box::new(move |file: &str| match swap {
                "other folder" => {
                    std::fs::rename(&drive, &away).unwrap();
                    std::fs::create_dir(&drive).unwrap();
                }
                "gone" => std::fs::remove_file(file).unwrap(),
                _ => {}
            }));
        }
        r.svc.delete_with_files(&r.admin, q.id, None).await.unwrap();
        assert_eq!(
            r.store.movie_in_library(603).unwrap(),
            swap != "gone",
            "{swap}"
        );
    }
}

/// How a file is there that did not come through the request.
#[tokio::test]
async fn files_that_did_not_come_through_the_request_stay() {
    for how in [
        "by hand",
        "manual import",
        "under way before",
        "swapped by hand",
        "swapped, same size",
        "imported elsewhere",
        "no history",
        "not dated",
    ] {
        let r = rig();
        {
            // The film stands in Radarr already and is loading.
            let mut w = r.world.lock().unwrap();
            let id = w.add("movie", json!({"tmdbId": 603, "monitored": true}));
            w.row(id, "grabbed", "early", json!({}));
        }
        let q = r.film(603);
        r.round().await;
        {
            let mut w = r.world.lock().unwrap();
            let kind = match how {
                "by hand" => How::ByHand,
                "manual import" => How::Manual,
                "under way before" => How::Loaded("early"),
                _ => How::Fetched,
            };
            w.import(1, &[(0, 0)], "/media/Film/film.mkv", kind);
            match how {
                "swapped by hand" => w.files[0]["size"] = json!(5),
                "swapped, same size" => w.files[0]["dateAdded"] = json!("2026-03-01T12:00:00Z"),
                "imported elsewhere" => {
                    w.files[0]["path"] = json!("/media/Film/other.mkv");
                }
                "no history" => w.history.clear(),
                "not dated" => drop(w.files[0].as_object_mut().unwrap().remove("dateAdded")),
                _ => {}
            }
        }
        let m = said(r.svc.delete_with_files(&r.admin, q.id, None).await);
        assert!(
            m.contains("nachweislich") && m.contains("nichts gelöscht"),
            "{how}: {m}"
        );
        assert!(
            deletes(&r).is_empty() && r.svc.get(&r.admin, q.id).is_ok(),
            "{how}"
        );
    }
}

// The service was set up anew: same address, same number, same film, but nothing of it is ours.
#[tokio::test]
async fn a_service_set_up_anew_loses_nothing() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    {
        let mut w = r.world.lock().unwrap();
        w.setup = 1;
        w.import(1, &[(0, 0)], "/media/Film/film.mkv", How::Fetched);
    }
    said(r.svc.delete_with_files(&r.admin, q.id, None).await);
    assert!(deletes(&r).is_empty());
}

// Something changes between the first look and the first delete.
#[tokio::test]
async fn a_change_between_the_looks_stops_everything() {
    let r = rig();
    let q = r.show(&[(1, 2)]);
    r.round().await;
    loads(&r, &[1]);
    r.world.lock().unwrap().after_quiet = Some(Box::new(|w| {
        w.import(1, &[(1, 2)], "/media/Show/Season 1/e2.mkv", How::Fetched);
    }));
    assert!(said(r.svc.delete_with_files(&r.admin, q.id, None).await).contains("nichts gelöscht"));
    assert!(deletes(&r).is_empty() && r.svc.get(&r.admin, q.id).is_ok());
}

// A film outside the title in the library that is the same file by name and size.
#[tokio::test]
async fn a_file_the_library_lists_for_another_title_stays() {
    let r = rig();
    let (d, q, path) = a_seen_film(&r).await;
    let other = d.item(&r, "movie", "film-9", None, json!({"tmdb": 9}));
    d.file(&r, other, "Other/film.mkv", 1920);
    assert!(said(r.svc.delete_with_files(&r.admin, q, None).await).contains("Mediathek"));
    assert!(there(&path) && deletes(&r).is_empty());
}
