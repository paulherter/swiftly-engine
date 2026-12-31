//! Who asked for a title, as a tag on it in Radarr or Sonarr.

use engine_domain::SettingRepo;

use super::*;

const EDIT_FILM: &str = "PUT /movie/editor";
const EDIT_SHOW: &str = "PUT /series/editor";

/// A rig whose connections tag, and the admin is called Mara Winter.
fn tagging() -> Rig {
    let r = rig();
    person(&r, 1, "Mara Winter");
    switch(&r, true);
    r
}

fn switch(r: &Rig, on: bool) {
    for k in [ArrKind::Radarr, ArrKind::Sonarr] {
        let mut i = input(k, false, KEY);
        i.extras.tag_requests = on;
        r.svc.arr_update(&r.admin, r.service(k), i).unwrap();
    }
}

fn person(r: &Rig, n: u8, name: &str) -> Actor {
    let (id, name) = (Id::from_bytes([n; 16]), name.to_owned());
    r.store
        .db()
        .write_blocking(move |tx| {
            let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
            tx.conn().execute("INSERT INTO user(id,name,policy,config,created_at) VALUES (?1,?2,?3,'{}',0) ON CONFLICT(id) DO UPDATE SET name = ?2", rusqlite::params![id.as_bytes().to_vec(), name, policy]).unwrap();
            Ok(())
        })
        .unwrap();
    Actor { id, admin: true }
}

fn show_of(r: &Rig, a: &Actor, season: u32) -> Request {
    let n = NewRequest {
        kind: Some(RequestKind::Tv),
        tmdb_id: 95_396,
        tvdb_id: Some(371_980),
        title: "Show".into(),
        seasons: vec![(season, 2)],
        ..Default::default()
    };
    let q = r.svc.create(a, n).unwrap();
    if q.state == RequestState::Pending {
        return r.svc.approve(&r.admin, q.id).unwrap();
    }
    q
}

/// The words on the only title of the service.
fn worn(r: &Rig) -> Vec<String> {
    let w = r.world.lock().unwrap();
    let all: Vec<&Value> = w.movies.values().chain(w.series.values()).collect();
    assert_eq!(all.len(), 1);
    let ids = all[0]["tags"].as_array().unwrap().iter();
    let mut l: Vec<String> = ids
        .map(|t| w.tags[t.as_u64().unwrap() as usize - 1].clone())
        .collect();
    l.sort();
    l
}

fn rows(r: &Rig) -> usize {
    let all = SettingRepo::list(&r.store).unwrap();
    all.iter()
        .filter(|(k, _)| k.starts_with("requests.tags."))
        .count()
}

/// Radarr has film 603 already, with a tag of its owner and settings of its own.
fn there(r: &Rig, tags: &[&str], monitored: bool) -> Value {
    let mut w = r.world.lock().unwrap();
    w.tags = vec!["other".into(), "kids".into(), "Mara-Winter".into()];
    let ids = tags.iter().map(|t| w.tags.iter().position(|x| x == t));
    let ids: Vec<usize> = ids.map(|i| i.unwrap() + 1).collect();
    let film = json!({"tmdbId": 603, "hasFile": false, "monitored": monitored, "qualityProfileId": 9, "path": "/own/Film", "rootFolderPath": "/own", "tags": ids, "something": {"new": 1}});
    let id = w.add("movie", film);
    w.movies[&id].clone()
}

#[tokio::test]
async fn a_new_film_gets_the_name_and_loses_it_when_the_request_is_taken_back() {
    let r = tagging();
    let q = r.film(603);
    r.round().await;
    assert_eq!(worn(&r), ["mara-winter"]);
    r.round().await;
    assert_eq!((r.count("POST /tag"), r.count(EDIT_FILM)), (1, 0));
    r.svc.delete(&r.admin, q.id).unwrap();
    r.round().await;
    assert_eq!(worn(&r), Vec::<String>::new());
    assert_eq!((r.count(EDIT_FILM), rows(&r)), (1, 0));
    // The film itself stays, and the tag as well: the next one uses it.
    r.film(603);
    r.round().await;
    r.round().await;
    assert_eq!(worn(&r), ["mara-winter"]);
    assert_eq!(r.count("POST /tag"), 1);
}

#[tokio::test]
async fn without_the_switch_nothing_is_tagged() {
    let r = rig();
    person(&r, 1, "Mara Winter");
    let q = r.film(603);
    r.round().await;
    r.svc.delete(&r.admin, q.id).unwrap();
    r.round().await;
    assert_eq!((worn(&r).len(), rows(&r)), (0, 0));
    let w = r.world.lock().unwrap();
    assert!(!w.reads.iter().any(|p| p == "/tag"), "{:?}", w.reads);
}

#[tokio::test]
async fn a_film_that_is_there_already_keeps_everything_else() {
    // Watched there already: nothing but the tag changes.
    let r = tagging();
    let mut was = there(&r, &["kids"], true);
    let q = r.film(603);
    r.round().await;
    assert_eq!(worn(&r), ["Mara-Winter", "kids"]);
    let now = |r: &Rig| r.world.lock().unwrap().movies.values().next().cloned();
    let mut is = now(&r).unwrap();
    is["tags"] = Value::Null;
    let tags = was["tags"].take();
    assert_eq!(is, was);
    assert_eq!(r.count("PUT /movie/1"), 0);
    // Taken back: the tag of the owner stays.
    r.svc.delete(&r.admin, q.id).unwrap();
    r.round().await;
    was["tags"] = tags;
    assert_eq!(now(&r).unwrap(), was);
    assert_eq!(r.count("POST /tag"), 0);
}

#[tokio::test]
async fn a_name_somebody_put_there_by_hand_is_never_taken_off() {
    for monitored in [true, false] {
        let r = tagging();
        there(&r, &["Mara-Winter"], monitored);
        let q = r.film(603);
        r.round().await;
        r.svc.delete(&r.admin, q.id).unwrap();
        r.round().await;
        assert_eq!(worn(&r), ["Mara-Winter"]);
        assert_eq!((r.count(EDIT_FILM), rows(&r)), (0, 0));
    }
}

#[tokio::test]
async fn a_tag_every_title_of_the_connection_gets_is_not_taken_off() {
    let r = tagging();
    r.world.lock().unwrap().tags = vec!["mara-winter".into()];
    let mut i = input(ArrKind::Radarr, false, KEY);
    (i.extras.tag_requests, i.tags) = (true, vec![1]);
    r.svc
        .arr_update(&r.admin, r.service(ArrKind::Radarr), i)
        .unwrap();
    let q = r.film(603);
    r.round().await;
    r.svc.delete(&r.admin, q.id).unwrap();
    r.round().await;
    assert_eq!(worn(&r), ["mara-winter"]);
}

#[tokio::test]
async fn two_people_ask_for_one_show_and_each_takes_only_the_own_name_back() {
    let r = tagging();
    let tom = person(&r, 2, "Tom");
    let a = show_of(&r, &r.admin, 1);
    r.round().await;
    let b = show_of(&r, &tom, 2);
    r.round().await;
    assert_eq!(worn(&r), ["mara-winter", "tom"]);
    r.svc.delete(&r.admin, a.id).unwrap();
    r.round().await;
    assert_eq!(worn(&r), ["tom"]);
    r.svc.delete(&r.admin, b.id).unwrap();
    r.round().await;
    assert_eq!((worn(&r).len(), rows(&r)), (0, 0));
    assert_eq!((r.count("POST /tag"), r.count(EDIT_SHOW)), (2, 2));
}

#[tokio::test]
async fn the_name_stays_while_somebody_of_that_name_still_asks() {
    // The same person with two requests, and another one whose name makes the same tag.
    let r = tagging();
    let other = person(&r, 2, "mara_winter");
    let l = [
        show_of(&r, &r.admin, 1),
        show_of(&r, &r.admin, 2),
        show_of(&r, &other, 3),
    ];
    r.round().await;
    for q in &l {
        assert_eq!(worn(&r), ["mara-winter"]);
        r.svc.delete(&r.admin, q.id).unwrap();
        r.round().await;
    }
    assert_eq!(worn(&r).len(), 0);
}

#[tokio::test]
async fn a_request_from_before_the_switch_keeps_the_name_as_well() {
    let r = tagging();
    switch(&r, false);
    let old = show_of(&r, &r.admin, 1);
    r.round().await;
    assert_eq!(worn(&r).len(), 0);
    switch(&r, true);
    let new = show_of(&r, &r.admin, 2);
    r.round().await;
    r.svc.delete(&r.admin, new.id).unwrap();
    // Switched off again: what came from here still goes.
    switch(&r, false);
    r.round().await;
    assert_eq!(worn(&r), ["mara-winter"]);
    r.svc.delete(&r.admin, old.id).unwrap();
    r.round().await;
    assert_eq!(worn(&r).len(), 0);
}

// `requests.also.<id>`: people who asked for what somebody else had asked for already.
#[tokio::test]
async fn whoever_asks_for_the_same_film_later_gets_a_tag_too() {
    let r = tagging();
    let tom = person(&r, 2, "Tom");
    let q = r.film(603);
    r.round().await;
    let also = json!([{"user": tom.id, "seasons": []}]);
    SettingRepo::set(&r.store, &format!("requests.also.{}", q.id), also, 0).unwrap();
    let n = NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: 603,
        title: "Film 603".into(),
        ..Default::default()
    };
    assert_eq!(r.svc.create(&tom, n).unwrap().id, q.id, "one request");
    r.round().await;
    assert_eq!(worn(&r), ["mara-winter", "tom"]);
    // The first one takes it back and the request becomes the other one's.
    SettingRepo::remove(&r.store, &format!("requests.also.{}", q.id)).unwrap();
    let mut mine = r.get(q.id);
    mine.user_id = tom.id;
    r.store
        .db()
        .write_blocking(move |tx| {
            let ids = rusqlite::params![tom.id.as_bytes().to_vec(), q.id.as_bytes().to_vec()];
            let n = tx
                .conn()
                .execute("UPDATE request SET user_id = ?1 WHERE id = ?2", ids);
            assert_eq!(n.unwrap(), 1);
            Ok(())
        })
        .unwrap();
    // As after a restart: every row is looked at once.
    let again = use_cases(&r.store, &r.world, &r.now);
    again.dispatch_approved().await.unwrap();
    assert_eq!(worn(&r), ["tom"]);
}

#[tokio::test]
async fn a_tag_that_can_not_be_set_does_not_hold_up_the_request() {
    for call in ["GET /tag", "POST /tag", EDIT_FILM] {
        let r = tagging();
        if call == EDIT_FILM {
            there(&r, &["kids"], true);
        }
        r.world.lock().unwrap().broken = Some((call, 500));
        let q = r.film(603);
        r.round().await;
        let now = r.get(q.id);
        assert_eq!(
            (now.state, now.error),
            (RequestState::Processing, None),
            "{call}"
        );
        assert!(!worn(&r).iter().any(|t| t.starts_with('m')), "{call}");
        // It rests, and is there later.
        r.world.lock().unwrap().broken = None;
        r.round().await;
        assert!(!worn(&r).iter().any(|t| t.starts_with("mara")), "{call}");
        r.later(11 * 60_000);
        r.round().await;
        assert!(
            worn(&r)
                .iter()
                .any(|t| t.eq_ignore_ascii_case("mara-winter")),
            "{call}"
        );
        // It counts as ours.
        r.svc.delete(&r.admin, q.id).unwrap();
        r.round().await;
        assert!(
            !worn(&r)
                .iter()
                .any(|t| t.eq_ignore_ascii_case("mara-winter")),
            "{call}"
        );
    }
}

#[tokio::test]
async fn a_request_taken_back_while_radarr_is_away_loses_its_tag_later() {
    let r = tagging();
    let q = r.film(603);
    r.round().await;
    r.svc.delete(&r.admin, q.id).unwrap();
    r.world.lock().unwrap().down = true;
    r.round().await;
    r.world.lock().unwrap().down = false;
    assert_eq!(worn(&r), ["mara-winter"]);
    // Also over a restart.
    let again = use_cases(&r.store, &r.world, &r.now);
    again.dispatch_approved().await.unwrap();
    assert_eq!((worn(&r).len(), rows(&r)), (0, 0));
}

#[tokio::test]
async fn an_answer_that_gets_lost_does_not_make_the_own_tag_a_foreign_one() {
    let r = tagging();
    r.world.lock().unwrap().faults = [(603, Fault::Lost)].into();
    let q = r.film(603);
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Approved);
    r.later(31_000);
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Processing);
    assert_eq!(worn(&r), ["mara-winter"]);
    r.svc.delete(&r.admin, q.id).unwrap();
    r.round().await;
    assert_eq!(worn(&r).len(), 0);
}

#[tokio::test]
async fn a_declined_request_and_a_film_that_is_gone_there_leave_nothing() {
    let r = tagging();
    let q = r.film(603);
    r.round().await;
    r.svc.decline(&r.admin, q.id, None).unwrap();
    r.round().await;
    assert_eq!((worn(&r).len(), rows(&r)), (0, 0));

    let r = tagging();
    let q = r.film(603);
    r.round().await;
    r.world.lock().unwrap().movies.clear();
    r.svc.delete(&r.admin, q.id).unwrap();
    r.round().await;
    assert_eq!((r.count(EDIT_FILM), rows(&r)), (0, 0));
}

/// What the test logs, line by line.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// How often a title was passed over because something else held it.
    fn held(&self) -> usize {
        let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
        text.matches("the title is held").count()
    }
}

/// Until what goes on behind the answer has asked its last question.
async fn quiet(r: &Rig) {
    let asked = || r.world.lock().unwrap().asked;
    let mut last = None;
    while last != Some(asked()) {
        last = Some(asked());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

// Calling the title off goes on behind the answer and holds the title. A round in that moment passes it over, the next one after it
// takes the name off.
#[tokio::test]
async fn a_name_passes_to_the_second_one_and_goes_when_that_one_takes_it_back_too() {
    for at_once in [true, false] {
        let log = Log::default();
        let out = log.clone();
        let _log = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(move || out.clone())
                .finish(),
        );
        let r = tagging();
        let tom = person(&r, 2, "Tom");
        let q = r.film(603);
        r.round().await;
        // Somebody puts one there by hand.
        {
            let mut w = r.world.lock().unwrap();
            w.tags.push("kids".into());
            let kids = json!(w.tags.len());
            let film = w.movies.values_mut().next().unwrap();
            film["tags"].as_array_mut().unwrap().push(kids);
        }
        let n = NewRequest {
            kind: Some(RequestKind::Movie),
            tmdb_id: 603,
            title: "Film 603".into(),
            ..Default::default()
        };
        r.svc.create(&tom, n).unwrap();
        r.round().await;
        assert_eq!(worn(&r), ["kids", "mara-winter", "tom"]);
        r.svc.take_back(&r.admin, q.id).await.unwrap();
        r.round().await;
        assert_eq!(worn(&r), ["kids", "tom"]);

        r.svc.take_back(&tom, q.id).await.unwrap();
        let before = log.held();
        if at_once {
            r.round().await;
            // Nothing but the held title keeps it.
            let kept = worn(&r) == ["kids", "tom"];
            assert_eq!(kept, log.held() > before);
        }
        quiet(&r).await;
        let before = log.held();
        r.round().await;
        assert_eq!(log.held(), before, "nobody holds it any more");
        assert_eq!((worn(&r), rows(&r)), (vec!["kids".to_owned()], 0));
        let edits = r.count(EDIT_FILM);
        for _ in 0..3 {
            r.round().await;
        }
        assert_eq!(worn(&r), ["kids"]);
        assert_eq!(r.count(EDIT_FILM), edits);
    }
}
