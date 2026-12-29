//! Requests moved from Seerr: Radarr or Sonarr took them long ago, but nobody told the engine the number the title has there.
//! It is only read, by the TMDB or TVDB id. Nothing is ever sent, and nothing in the service changes.

use engine_domain::requests::RequestRepo;

use super::*;

const HOUR: i64 = 3_600_000;

/// The request as the move leaves it: on its way, without a number; `service`: the connection Seerr named.
pub(super) fn moved(r: &Rig, mut q: Request, service: Option<Id>) -> Id {
    q.state = RequestState::Processing;
    for s in &mut q.seasons {
        s.state = RequestState::Processing;
    }
    q.arr_service_id = service;
    RequestRepo::update(&r.store, &q).unwrap();
    q.id
}

/// Radarr has this film already; the answer is its number there.
pub(super) fn in_radarr(r: &Rig, tmdb: i64) -> i64 {
    let film = json!({"tmdbId": tmdb, "hasFile": false, "isAvailable": true, "monitored": true});
    r.world.lock().unwrap().add("movie", film)
}

/// How often the service was asked for a film by its TMDB id.
fn looked_up(r: &Rig) -> usize {
    let w = r.world.lock().unwrap();
    w.reads.iter().filter(|p| *p == "/movie").count()
}

#[tokio::test]
async fn a_moved_film_shows_its_download_and_is_never_sent_again() {
    for named in [true, false] {
        let r = rig();
        let radarr = r.service(ArrKind::Radarr);
        in_radarr(&r, 700);
        let number = in_radarr(&r, 603);
        let q = moved(&r, r.film(603), named.then_some(radarr));
        r.world.lock().unwrap().queue = vec![film_row(number, 603, "own")];
        assert!(r.svc.misses_numbers().unwrap());
        assert!(!r.svc.has_downloads().unwrap());
        r.svc.poll_queue().await.unwrap();
        let now = r.get(q);
        assert_eq!(
            (now.arr_id, now.arr_service_id),
            (Some(number), Some(radarr))
        );
        assert!(!r.svc.misses_numbers().unwrap());
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.get(q).progress, Some(60));
        r.round().await;
        assert_eq!(r.changes(), Vec::<String>::new());
    }
}

#[tokio::test]
async fn a_moved_film_fails_with_its_download_but_not_for_an_old_failure() {
    let r = rig();
    // The history was read before, up to where nothing had failed yet, and nothing is under way since.
    let done = r.film(700);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    r.svc.hook_movie_imported(700).unwrap();
    assert_eq!(r.state(done.id), RequestState::Available);
    let number = in_radarr(&r, 603);
    r.world.lock().unwrap().history = vec![film_failure(40, number, "old")];
    let q = moved(&r, r.film(603), None);
    for _ in 0..3 {
        r.svc.poll_queue().await.unwrap();
        r.later(180_000);
    }
    assert_eq!(r.get(q).arr_id, Some(number));
    assert_eq!(r.state(q), RequestState::Processing);
    // Not a word of the old failure. What it says is true now: the film is out, has no file, and nothing is at work on it.
    assert_eq!(
        r.get(q).error.as_deref(),
        Some("Die Suche hat nichts Passendes gefunden.")
    );
    let new = film_failure(41, number, "new");
    r.world.lock().unwrap().history.insert(0, new);
    r.svc.poll_queue().await.unwrap();
    r.later(180_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q), RequestState::Failed);
}

#[tokio::test]
async fn a_moved_show_follows_its_own_seasons() {
    let r = rig();
    let show = json!({"tvdbId": 371_980, "seasons": [{"seasonNumber": 1, "monitored": true}, {"seasonNumber": 2, "monitored": true}]});
    let number = r.world.lock().unwrap().add("series", show);
    let q = moved(&r, r.show(&[(2, 2)]), Some(r.service(ArrKind::Sonarr)));
    let row = |season: u32, left: f64| {
        json!({"id": season, "seriesId": number, "seasonNumber": season, "downloadId": format!("d{season}"),
               "size": 100.0, "sizeleft": left, "status": "downloading"})
    };
    r.world.lock().unwrap().queue = vec![row(1, 90.0)];
    r.svc.poll_queue().await.unwrap();
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(q).arr_id, Some(number));
    assert_eq!(r.get(q).progress, None, "season 1 is somebody else's");
    r.world.lock().unwrap().queue.push(row(2, 40.0));
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(q).progress, Some(60));
    assert_eq!(r.changes(), Vec::<String>::new());
}

#[tokio::test]
async fn a_moved_film_radarr_does_not_have_stays_as_it_is() {
    let r = rig();
    in_radarr(&r, 700);
    let q = moved(&r, r.film(603), None);
    let was = r.get(q);
    for _ in 0..3 {
        r.svc.poll_queue().await.unwrap();
    }
    assert_eq!(looked_up(&r), 1, "asked now and then, not every round");
    r.later(HOUR);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(looked_up(&r), 2);
    r.later(30 * 24 * HOUR);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(q), was);
    assert_eq!(r.changes(), Vec::<String>::new());
}

/// Profile and folder of the request are numbers of the connection Seerr named, and HD and 4K are two versions.
#[tokio::test]
async fn a_moved_film_is_not_looked_for_in_another_connection() {
    let r = rig();
    in_radarr(&r, 603);
    let gone = Id::from_bytes([9; 16]);
    let a = moved(&r, r.film(603), Some(gone));
    let b = moved(&r, r.film_in(true), None);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(looked_up(&r), 0);
    assert_eq!((r.get(a).arr_id, r.get(b).arr_id), (None, None));
    assert!(!r.svc.misses_numbers().unwrap(), "both rest now");
}

#[tokio::test]
async fn a_service_that_is_away_is_asked_once_and_keeps_nothing_waiting() {
    let r = rig();
    in_radarr(&r, 603);
    in_radarr(&r, 604);
    let films = [603, 604].map(|n| moved(&r, r.film(n), None));
    r.world.lock().unwrap().down = true;
    r.svc.poll_queue().await.unwrap();
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.world.lock().unwrap().reads.len(), 1);
    r.world.lock().unwrap().down = false;
    // What is approved goes out at once: a lookup never puts the connection to rest for a send.
    let new = r.film(605);
    r.round().await;
    assert_eq!(r.state(new.id), RequestState::Processing);
    r.later(HOUR);
    r.svc.poll_queue().await.unwrap();
    assert!(films.iter().all(|q| r.get(*q).arr_id.is_some()));
}

#[tokio::test]
async fn many_moved_films_get_their_numbers_round_by_round() {
    let r = rig();
    let made = r.film(1000);
    let films: Vec<Id> = (1..=25)
        .map(|n| {
            in_radarr(&r, n);
            let q = Request {
                id: Id::from_bytes(rand::random()),
                tmdb_id: Some(n),
                ..made.clone()
            };
            RequestRepo::insert(&r.store, &q).unwrap();
            moved(&r, q, None)
        })
        .collect();
    let known = || films.iter().filter(|q| r.get(**q).arr_id.is_some()).count();
    r.svc.poll_queue().await.unwrap();
    assert_eq!(known(), 20);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(known(), 25);
}
