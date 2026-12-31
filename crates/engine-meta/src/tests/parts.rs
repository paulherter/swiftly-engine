//! A title TMDB answers only in parts: some titles fail for good as soon as one of the extras, or
//! all of them together, are asked for with them.

use std::sync::Mutex;

use engine_domain::requests::RequestKind;
use serde_json::{Value, json};

use super::*;

/// TMDB with one odd title. Which answers it refuses, and how, can change while it runs.
#[derive(Clone, Default)]
struct Odd(Arc<Mutex<OddState>>);

#[derive(Default)]
struct OddState {
    /// Every question with one of these parts gets `status` (200: an answer that is no JSON); `""`
    /// is the title alone, `"a,b"` exactly these parts together.
    refused: Vec<&'static str>,
    status: u16,
    offline: bool,
    /// The parts of every question so far (`""`: none).
    asked: Vec<String>,
}

impl Odd {
    fn new(status: u16, refused: &[&'static str]) -> Odd {
        let odd = Odd::default();
        odd.refuse(status, refused);
        odd
    }

    fn refuse(&self, status: u16, refused: &[&'static str]) {
        let mut s = self.0.lock().unwrap();
        (s.status, s.refused) = (status, refused.to_vec());
    }

    /// How many questions there were since the last look.
    fn asked(&self) -> usize {
        std::mem::take(&mut self.0.lock().unwrap().asked).len()
    }

    fn client(&self) -> TmdbClient<Odd> {
        let key = Secret::new("eyJsecret.key.123");
        TmdbClient::with_rate(self.clone(), key, "en-US", "US", 1000)
    }
}

fn whole(tv: bool) -> Value {
    let mut v = json!({
        "id": 779,
        "overview": "Allan Gray and the vampire.",
        "tagline": "A dream",
        "credits": {"cast": [{"id": 1, "name": "Julian West", "character": "Allan"}], "crew": []},
        "external_ids": {"imdb_id": "tt0023649", "tvdb_id": 4242},
        "keywords": {"keywords": [{"id": 3133, "name": "vampire"}]},
        "images": {"posters": [], "backdrops": [], "logos": []},
        "videos": {"results": []},
    });
    if tv {
        v["name"] = json!("Vampyr");
        v["first_air_date"] = json!("1932-05-06");
        v["seasons"] = json!([{"season_number": 1, "episode_count": 3}]);
        v["content_ratings"] = json!({"results": [{"iso_3166_1": "US", "rating": "TV-14"}]});
    } else {
        v["title"] = json!("Vampyr");
        v["release_date"] = json!("1932-05-06");
        v["release_dates"] = json!({"results": [
            {"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3}]}
        ]});
    }
    v
}

const PARTS: [&str; 7] = [
    "credits",
    "external_ids",
    "keywords",
    "images",
    "videos",
    "release_dates",
    "content_ratings",
];

impl HttpTransport for Odd {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
        let parts = r
            .url
            .query_pairs()
            .find(|(k, _)| k == "append_to_response")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        let mut s = self.0.lock().unwrap();
        s.asked.push(parts.clone());
        if s.offline {
            return Err(swiftly_net::ErrorKind::Transport(
                swiftly_net::TransportReason::Other("offline".into()),
            ));
        }
        let together = s.refused.contains(&parts.as_str());
        let parts: Vec<&str> = parts.split(',').collect();
        if together || parts.iter().any(|p| s.refused.contains(p)) {
            let body = if s.status == 200 {
                "{\"id\": 779,"
            } else {
                "{}"
            };
            return Ok(HttpResponse::new(s.status, body));
        }
        let mut v = whole(r.url.path().contains("/tv/"));
        for p in PARTS.iter().filter(|p| !parts.contains(*p)) {
            v.as_object_mut().unwrap().remove(*p);
        }
        Ok(HttpResponse::new(200, v.to_string()))
    }
}

#[tokio::test]
async fn a_title_tmdb_refuses_as_a_whole_is_put_together_from_its_parts() {
    let odd = Odd::new(500, &["credits"]);
    let c = odd.client();
    let film = c.discover_detail(RequestKind::Movie, 779).await.unwrap();
    assert_eq!(film.card.title, "Vampyr");
    assert_eq!(film.facts.rating.as_deref(), Some("PG-13"));
    assert_eq!(film.facts.keywords, [3133]);
    assert_eq!(odd.asked(), 7, "the whole, the title alone, five parts");

    let show = c.discover_detail(RequestKind::Tv, 779).await.unwrap();
    assert_eq!((show.tvdb_id, show.seasons.len()), (Some(4242), 1));
    assert_eq!(show.facts.rating.as_deref(), Some("TV-14"));

    // Nothing is asked twice for a title that is answered.
    odd.refuse(500, &[]);
    odd.asked();
    c.discover_detail(RequestKind::Movie, 779).await.unwrap();
    assert_eq!(odd.asked(), 1);
}

#[tokio::test]
async fn what_tmdb_does_not_say_is_never_made_up() {
    // A show without its TVDB id would be asked for as another one.
    let c = Odd::new(500, &["external_ids"]).client();
    assert!(c.discover_detail(RequestKind::Tv, 779).await.is_err());
    let film = c.discover_detail(RequestKind::Movie, 779).await.unwrap();
    assert_eq!(film.facts.rating.as_deref(), Some("PG-13"));

    let c = Odd::new(500, &["release_dates"]).client();
    let film = c.discover_detail(RequestKind::Movie, 779).await.unwrap();
    assert_eq!(film.facts.rating, None);
    // The question the age limit is decided by stays an error.
    let q = [("append_to_response", "release_dates")];
    assert!(c.raw_json("movie/779", &q).await.is_err());
}

#[tokio::test]
async fn other_errors_cost_no_second_call() {
    for status in [401, 403, 429] {
        let odd = Odd::new(status, &["credits"]);
        let got = odd.client().discover_detail(RequestKind::Movie, 779).await;
        assert!(got.is_err(), "{status}");
        assert_eq!(odd.asked(), 1, "{status}");
    }
    let odd = Odd::default();
    odd.0.lock().unwrap().offline = true;
    let got = odd.client().discover_detail(RequestKind::Movie, 779).await;
    assert_eq!(got.unwrap_err(), TmdbError::Network);
    assert_eq!(odd.asked(), 1);
}

#[tokio::test]
async fn while_tmdb_is_down_a_title_costs_one_call() {
    let odd = Odd::new(500, &["", "credits"]);
    let c = odd.client();
    let got = c.discover_detail(RequestKind::Movie, 779).await;
    assert_eq!(got.unwrap_err(), TmdbError::Server(500));
    assert_eq!(odd.asked(), 2, "the first one finds out");
    for id in 780..785 {
        assert!(c.discover_detail(RequestKind::Movie, id).await.is_err());
        assert!(c.details(Kind::Movie, id).await.is_err());
    }
    assert_eq!(odd.asked(), 10);
    // Any answer says that TMDB is back.
    odd.refuse(500, &["credits"]);
    c.raw_json("movie/1", &[]).await.unwrap();
    c.discover_detail(RequestKind::Movie, 779).await.unwrap();
}

#[tokio::test]
async fn a_title_that_seems_away_or_garbled_is_there_when_it_answers_alone() {
    for status in [404, 200, 500] {
        let odd = Odd::new(
            status,
            &["credits,external_ids,keywords,release_dates,videos"],
        );
        let c = odd.client();
        let film = c.discover_detail(RequestKind::Movie, 779).await.unwrap();
        assert_eq!(film.card.title, "Vampyr", "{status}");
        assert_eq!(film.facts.rating.as_deref(), Some("PG-13"), "{status}");
        assert_eq!(odd.asked(), 7, "{status}");

        // The Seerr-compatible page gets everything it asked for, or the error.
        let q = [("append_to_response", "credits,external_ids")];
        odd.refuse(status, &["credits,external_ids"]);
        let v = c.raw_json("movie/779", &q).await.unwrap();
        assert_eq!(v["external_ids"]["tvdb_id"], 4242, "{status}");
        assert!(v["credits"].is_object(), "{status}");
        odd.refuse(status, &["credits"]);
        assert!(c.raw_json("movie/779", &q).await.is_err(), "{status}");
    }
}

fn vampyr(f: &Fix) -> Id {
    let ids = vec![(Provider::Tmdb, "779".into())];
    f.add_movie("Vampyr [tmdbid-779]", "Vampyr", None, ids).0
}

fn state_of(f: &Fix, id: Id) -> MetaState {
    let v = SettingRepo::get(&f.store, &state_key(&id)).unwrap();
    v.map(|v| serde_json::from_value(v).unwrap())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_film_in_the_library_is_filled_with_what_tmdb_says() {
    let f = Fix::new();
    let id = vampyr(&f);
    let odd = Odd::new(500, &["credits"]);
    let job = MetaJob::new(f.env(), Some(odd.client()));
    job.run_item(id).await.unwrap();
    let row = f.row(id);
    assert!(row.overview.is_some());
    assert_eq!(row.official_rating.as_deref(), Some("PG-13"));
    assert_eq!(state_of(&f, id).failures, 0, "done");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unread_age_rating_is_asked_for_again() {
    let f = Fix::new();
    let id = vampyr(&f);
    let odd = Odd::new(500, &["release_dates"]);
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut env = f.env();
    let c = Arc::clone(&clock);
    env.clock = Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst));
    let job = MetaJob::new(env, Some(odd.client()));
    job.run_item(id).await.unwrap();
    assert!(f.row(id).overview.is_some());
    assert_eq!(f.row(id).official_rating, None);
    assert_eq!(state_of(&f, id).failures, 1);

    odd.refuse(500, &[]);
    odd.asked();
    clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
    while job.restore_pictures(5).await.unwrap() {}
    assert_eq!(odd.asked(), 0, "not so soon");
    clock.fetch_add(61 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    while job.restore_pictures(5).await.unwrap() {}
    assert_eq!(f.row(id).official_rating.as_deref(), Some("PG-13"));
    assert_eq!(state_of(&f, id).failures, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_tmdb_does_not_have_costs_one_more_call_once() {
    let f = Fix::new();
    let id = vampyr(&f);
    let odd = Odd::new(404, &["", "credits"]);
    let job = MetaJob::new(f.env(), Some(odd.client()));
    assert_eq!(job.run_item(id).await.unwrap(), Outcome::NoMatch);
    assert_eq!(odd.asked(), 2);
    assert!(state_of(&f, id).negative);
    job.run_item(id).await.unwrap();
    while job.restore_pictures(5).await.unwrap() {}
    assert_eq!(odd.asked(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_garbled_answer_is_asked_for_again() {
    let f = Fix::new();
    let id = vampyr(&f);
    let odd = Odd::new(200, &["", "credits"]);
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut env = f.env();
    let c = Arc::clone(&clock);
    env.clock = Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst));
    let job = MetaJob::new(env, Some(odd.client()));
    assert_eq!(job.run_item(id).await.unwrap(), Outcome::Deferred);
    assert_eq!(state_of(&f, id).failures, 1);

    odd.refuse(200, &[]);
    odd.asked();
    clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
    while job.restore_pictures(5).await.unwrap() {}
    assert_eq!(odd.asked(), 0, "not so soon");
    clock.fetch_add(61 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    while job.restore_pictures(5).await.unwrap() {}
    assert!(f.row(id).overview.is_some());
    assert_eq!(state_of(&f, id).failures, 0);
}
