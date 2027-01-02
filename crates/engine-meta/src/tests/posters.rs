//! The posters of a big library: in which order they come and how soon.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;

/// An invented TMDB: every title is found, every picture takes its time.
#[derive(Clone)]
struct World {
    picture: Duration,
    answer: Duration,
    /// Paths of the pictures asked for, and when they were there.
    got: Arc<Mutex<Vec<(String, Instant)>>>,
}

impl World {
    fn new(picture: u64, answer: u64) -> World {
        World {
            picture: Duration::from_millis(picture),
            answer: Duration::from_millis(answer),
            got: Arc::default(),
        }
    }

    fn posters(&self) -> Vec<(String, Instant)> {
        let got = self.got.lock().unwrap();
        got.iter()
            .filter(|(p, _)| p.contains("/original/"))
            .cloned()
            .collect()
    }
}

impl HttpTransport for World {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
        let path = r.url.path().to_owned();
        if path.starts_with("/t/p/") {
            tokio::time::sleep(self.picture).await;
            let mut got = self.got.lock().unwrap();
            got.push((path, Instant::now()));
            return Ok(HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"));
        }
        tokio::time::sleep(self.answer).await;
        let id = path.rsplit('/').next().unwrap_or_default();
        let cast: Vec<_> = (0..12)
            .map(|n| {
                serde_json::json!({"id": format!("{id}{n}").parse::<i64>().unwrap_or(n), "name": format!("P {id} {n}"),
                    "character": "C", "order": n, "profile_path": format!("/face{id}x{n}.jpg")})
            })
            .collect();
        let body = serde_json::json!({
            "id": id.parse::<i64>().unwrap_or(1), "title": format!("Film {id}"), "overview": "Text.",
            "release_date": "2001-01-01", "poster_path": format!("/poster{id}.jpg"),
            "backdrop_path": format!("/back{id}.jpg"), "credits": {"cast": cast, "crew": []},
            "images": {"posters": [], "backdrops": [], "logos": []},
        });
        Ok(HttpResponse::new(200, body.to_string().into_bytes()))
    }
}

fn job(f: &Fix, w: &World, rate: u32) -> Arc<MetaJob<World>> {
    let c = TmdbClient::with_rate(
        w.clone(),
        Secret::new("eyJsecret.key.123"),
        "en-US",
        "US",
        rate,
    );
    Arc::new(MetaJob::new(f.env(), Some(c)))
}

fn films(f: &Fix, n: u32) -> Vec<Id> {
    (1..=n)
        .map(|i| {
            let id = vec![(Provider::Tmdb, i.to_string())];
            f.add_movie(&format!("F {i:04}"), &format!("F {i:04}"), None, id)
                .0
        })
        .collect()
}

fn kinds(f: &Fix, id: Id) -> Vec<String> {
    let mut v: Vec<String> = ImageRepo::list(&f.store, ImageOwner::Item, id)
        .unwrap()
        .into_iter()
        .map(|i| i.kind)
        .collect();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn posters_come_before_every_other_picture_and_the_rest_follows() {
    let f = Fix::new();
    let ids = films(&f, 20);
    let w = World::new(5, 1);
    let job = job(&f, &w, 1000);
    let mut queue: VecDeque<Id> = ids.iter().copied().collect();
    let mut done = 0;
    job.run_posters(|| queue.pop_front(), |o| done += u32::from(o.is_some()))
        .await;
    assert_eq!(done, 20);
    assert_eq!(w.got.lock().unwrap().len(), 20, "posters only");
    assert!(ids.iter().all(|id| kinds(&f, *id) == ["primary"]));
    while job.fetch_rest(7).await.unwrap() {}
    assert!(
        ids.iter()
            .all(|id| kinds(&f, *id) == ["backdrop", "primary"])
    );
    let people = f.store.people(ids[3]).unwrap();
    assert_eq!(people.len(), 12);
    for p in people {
        let face = ImageRepo::list(&f.store, ImageOwner::Person, p.person_id).unwrap();
        assert_eq!(face.len(), 1, "{}", p.name);
    }
    // Nothing is open any more: no title is asked for again.
    assert!(!job.restore_pictures(50).await.unwrap());
    assert_eq!(w.posters().len(), 20);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_somebody_looks_at_comes_next() {
    let f = Fix::new();
    let ids = films(&f, 60);
    let w = World::new(10, 1);
    let job = job(&f, &w, 1000);
    let wishes = engine_domain::PosterWishes::default();
    let mut queue: VecDeque<Id> = ids.iter().copied().collect();
    let mut asked = Vec::new();
    job.run_posters(
        || {
            if asked.len() == 12 {
                wishes.add(&[ids[50], ids[51]]);
            }
            let id = wishes.take().or_else(|| queue.pop_front())?;
            asked.push(id);
            Some(id)
        },
        |_| {},
    )
    .await;
    assert_eq!(asked[12..14], [ids[50], ids[51]]);
}

/// A restart between the poster and the rest loses nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_rest_survives_a_restart() {
    let f = Fix::new();
    let id = films(&f, 1)[0];
    let w = World::new(1, 1);
    job(&f, &w, 1000).run_poster(id).await.unwrap();
    assert_eq!(kinds(&f, id), ["primary"]);
    let mut env = f.env();
    env.clock = Arc::new(|| NOW + 11 * 60_000);
    let c = TmdbClient::with_rate(
        w.clone(),
        Secret::new("eyJsecret.key.123"),
        "en-US",
        "US",
        1000,
    );
    MetaJob::new(env, Some(c))
        .restore_pictures(50)
        .await
        .unwrap();
    assert_eq!(kinds(&f, id), ["backdrop", "primary"]);
}

/// How long until the first posters of a library of 600 films are there, the old way (a title with
/// all its pictures after the other) and the new one. Run it with `--run-ignored only --no-capture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[ignore = "a measurement of several minutes"]
async fn measure_the_first_posters() {
    let report = |name: &str, w: &World, start: Instant| {
        let p = w.posters();
        let at = |n: usize| p.get(n - 1).map(|(_, t)| (*t - start).as_secs_f32());
        eprintln!("{name}: 50 after {:?} s, 500 after {:?} s", at(50), at(500));
    };
    {
        let f = Fix::new();
        films(&f, 500);
        let w = World::new(200, 50);
        let job = job(&f, &w, 25);
        let start = Instant::now();
        let ids = f.store.pending_meta(&["movie", "series"], 0, 500).unwrap();
        for id in ids {
            job.run_item(id).await.unwrap();
        }
        report("one by one", &w, start);
    }
    let f = Fix::new();
    films(&f, 500);
    let w = World::new(200, 50);
    let job = job(&f, &w, 25);
    let start = Instant::now();
    let mut queue: VecDeque<Id> = f.store.without_poster(0, 500).unwrap().into();
    job.run_posters(|| queue.pop_front(), |_| {}).await;
    report("posters first", &w, start);
}

/// What Jellyfin had fetched is there before anybody is asked, and is not fetched again.
#[tokio::test(flavor = "multi_thread")]
async fn pictures_jellyfin_brought_are_used_instead_of_a_download() {
    let f = Fix::new();
    let ids = films(&f, 2);
    let old = Id::from_bytes([0xab; 16]);
    let library = f.dir.path().join("metadata/library");
    let dir = library.join("ab").join("ab".repeat(16));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("poster.png"), png_bytes()).unwrap();
    fs::write(dir.join("logo.png"), b"not a picture").unwrap();
    let w = World::new(1, 1);
    let job = job(&f, &w, 1000);
    let same = [(old, ids[0]), (Id::from_bytes([1; 16]), ids[1])];
    assert_eq!(job.take_over(&library, &same).unwrap(), 1);
    assert_eq!(kinds(&f, ids[0]), ["primary"]);
    assert_eq!(f.store.without_poster(0, 10).unwrap(), [ids[1]]);
    fs::remove_dir_all(&library).unwrap();
    for id in &ids {
        job.run_item(*id).await.unwrap();
        assert_eq!(kinds(&f, *id), ["backdrop", "primary"]);
    }
    let got: Vec<String> = w.posters().into_iter().map(|p| p.0).collect();
    assert_eq!(got, ["/t/p/original/poster2.jpg"]);
}

/// Continue watching, then the newest of a library, then its first screen by name, then the rest.
#[tokio::test]
async fn posters_come_in_the_order_people_see_them() {
    let f = Fix::new();
    let ids = films(&f, 100);
    let watched = ids[49];
    let user = engine_domain::UserRepo::create(
        &f.store,
        engine_domain::NewUser {
            name: "a".into(),
            password_hash: None,
            policy: engine_domain::Policy::default(),
            now: NOW,
        },
    )
    .unwrap();
    let key = f.row(watched).content_key;
    f.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO user_item_data (user_id, content_key, last_played_at, position_ms, updated_at) \
                     VALUES (?1, ?2, 5, 5, 5)",
                    (user.id.as_bytes(), &key),
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    let got = f.store.without_poster(0, 1000).unwrap();
    let at = |n: usize| ids.iter().position(|i| *i == got[n]).unwrap() + 1;
    assert_eq!(got.len(), 100);
    assert_eq!(at(0), 50, "continue watching");
    assert_eq!((at(1), at(40)), (100, 61), "the newest");
    assert_eq!((at(41), at(79)), (1, 39), "the first ones by name");
    assert_eq!(at(81), 60, "the rest, newest first");
}
