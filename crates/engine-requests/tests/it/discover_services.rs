//! Popular titles by streaming service, and turning the pages of a row: against a TMDB that holds
//! whole lists, never the real one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_db::Store;
use engine_domain::requests::{DiscoverCard, RequestKind, TitleDetail};
use engine_domain::{EngineError, Event, EventSink, Id, Policy};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{Actor, NewBlock, Requests, RequestsConfig, RowKind, RowPage, Slider};
use serde_json::{Value, json};

#[derive(Default)]
struct Data {
    /// (service or "", page) -> the films on it
    films: BTreeMap<(String, u32), Vec<i64>>,
    /// Services of films: (id, name, place in the country)
    services: Vec<(i64, &'static str, i64)>,
    region: String,
    down: bool,
    calls: Vec<(String, Vec<(String, String)>)>,
}

#[derive(Clone, Default)]
struct Mock(Arc<Mutex<Data>>);

impl Mock {
    fn with<T>(&self, f: impl FnOnce(&mut Data) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
    fn page(&self, service: &str, page: u32, ids: impl IntoIterator<Item = i64>) {
        let ids = ids.into_iter().collect();
        self.with(|d| d.films.insert((service.to_owned(), page), ids));
    }
    fn asked(&self, start: &str) -> usize {
        self.with(|d| d.calls.iter().filter(|(p, _)| p.starts_with(start)).count())
    }
}

fn unused<T: Send + 'static>() -> DFut<'static, T> {
    Box::pin(async { Err("unused".into()) })
}

impl DiscoverSource for Mock {
    fn region(&self) -> String {
        self.with(|d| d.region.clone())
    }
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        unused()
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async {
            Ok([1, 2, 3]
                .into_iter()
                .map(|id| DiscoverCard {
                    kind: RequestKind::Movie,
                    tmdb_id: id,
                    title: format!("Film {id}"),
                    year: None,
                    poster: None,
                    overview: None,
                    rating: None,
                    release_date: None,
                })
                .collect())
        })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        unused()
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        unused()
    }
    fn detail(&self, _: RequestKind, _: i64) -> DFut<'_, TitleDetail> {
        unused()
    }
    fn raw(&self, path: &str, query: &[(String, String)]) -> DFut<'_, Value> {
        let answer = self.with(|d| {
            d.calls.push((path.to_owned(), query.to_vec()));
            if d.down {
                return Err("server error 503".to_owned());
            }
            let q = |k: &str| query.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            if let Some(kind) = path.strip_prefix("watch/providers/") {
                let l: Vec<Value> = d
                    .services
                    .iter()
                    .filter(|_| kind == "movie")
                    .map(|(id, name, at)| json!({"provider_id": id, "provider_name": name, "logo_path": "/l.jpg", "display_priorities": {"DE": at}}))
                    .collect();
                return Ok(json!({"results": l}));
            }
            if let Some(rest) = path.strip_prefix("movie/") {
                // Even numbers are for everybody, odd ones for grown-ups.
                let id: i64 = rest.parse().unwrap();
                let c = if id % 2 == 0 { "0" } else { "18" };
                return Ok(json!({"release_dates": {"results": [
                    {"iso_3166_1": "DE", "release_dates": [{"certification": c}]}]}}));
            }
            let service = q("with_watch_providers").unwrap_or_default();
            let last = d.films.keys().filter(|(s, _)| *s == service).map(|(_, p)| *p).max();
            let page: u32 = q("page").unwrap().parse().unwrap();
            let ids = if path == "discover/movie" { d.films.get(&(service, page)) } else { None };
            let results: Vec<Value> = ids
                .into_iter()
                .flatten()
                .map(|id| json!({"id": id, "title": format!("Film {id}")}))
                .collect();
            Ok(json!({"page": page, "total_pages": last.unwrap_or(0), "results": results}))
        });
        Box::pin(async move { answer })
    }
}

struct Sink;
impl EventSink for Sink {
    fn emit(&self, _: Event) {}
}

struct Rig {
    svc: Requests,
    mock: Mock,
    now: Arc<Mutex<i64>>,
    admin: Actor,
    /// The edition of the last page, by service: sent along like an app does.
    edition: Mutex<BTreeMap<Option<i64>, i64>>,
}

fn rig() -> Rig {
    let store = Store::new();
    let now = Arc::new(Mutex::new(1_764_633_600_000_i64));
    let (clock, mock) = (Arc::clone(&now), Mock::default());
    mock.with(|d| d.region = "DE".into());
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(Sink),
        clock: Arc::new(move || *clock.lock().unwrap()),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: Some(Arc::new(mock.clone())),
    })
    .with_blocklist(Arc::new(store.clone()))
    .with_ratings(Arc::new(store));
    Rig {
        svc,
        mock,
        now,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
        edition: Mutex::default(),
    }
}

fn popular() -> Slider {
    Slider {
        kind: RowKind::Popular,
        media: Some(RequestKind::Movie),
        data: None,
        title: None,
        enabled: true,
    }
}

impl Rig {
    async fn page(&self, page: u32, service: Option<i64>) -> RowPage {
        self.page_for(&Policy::default(), page, service)
            .await
            .unwrap()
    }
    async fn page_for(
        &self,
        policy: &Policy,
        page: u32,
        service: Option<i64>,
    ) -> Result<RowPage, EngineError> {
        let edition = self.edition.lock().unwrap().get(&service).copied();
        let edition = edition.filter(|_| page > 1);
        let p = self
            .svc
            .row_page(&self.admin, policy, &popular(), page, service, edition)
            .await?;
        if let Some(e) = p.edition {
            self.edition.lock().unwrap().insert(service, e);
        }
        Ok(p)
    }
    fn block(&self, id: i64) {
        self.svc
            .block_add(
                &self.admin,
                NewBlock {
                    kind: RequestKind::Movie,
                    tmdb_id: Some(id),
                    tvdb_id: None,
                    title: "x".into(),
                    reason: None,
                },
            )
            .unwrap();
    }
    async fn names(&self) -> Vec<String> {
        let all = self.svc.services(&self.admin).await.unwrap();
        all.services.into_iter().map(|s| s.name).collect()
    }
}

fn ids(p: &RowPage) -> Vec<i64> {
    p.items.iter().map(|i| i.tmdb_id).collect()
}

fn child() -> Policy {
    Policy {
        parental_rating: Some("12".into()),
        ..Policy::default()
    }
}

#[tokio::test]
async fn a_row_goes_on_page_by_page_without_doubles_and_ends() {
    let r = rig();
    r.mock.page("", 1, 1..=20);
    r.mock.page("", 2, (20..=39).chain([39]));
    r.mock.page("", 3, 40..=45);
    let (p1, p2, p3) = (
        r.page(1, None).await,
        r.page(2, None).await,
        r.page(3, None).await,
    );
    assert_eq!((ids(&p1), p1.next_page), ((1..=20).collect(), Some(2)));
    // Film 20 moved down between the two calls.
    assert_eq!((ids(&p2), p2.next_page), ((21..=39).collect(), Some(3)));
    assert_eq!((ids(&p3), p3.next_page), ((40..=45).collect(), None));
}

#[tokio::test]
async fn blocked_titles_are_not_offered() {
    let r = rig();
    r.mock.page("", 1, 1..=20);
    r.block(2);
    assert!(!ids(&r.page(1, None).await).contains(&2));
    let trend = r.svc.trending(&r.admin).await.unwrap();
    let trend: Vec<_> = trend.iter().map(|m| m.card.tmdb_id).collect();
    assert_eq!(trend, [1, 3]);
    // Blocked later: gone at the next look, TMDB is not asked again.
    r.block(3);
    assert!(!ids(&r.page(1, None).await).contains(&3));
    assert_eq!(r.mock.asked("discover/"), 1);
}

#[tokio::test]
async fn a_page_that_lost_titles_is_filled_up_from_the_next_ones() {
    let r = rig();
    // For a child ten of the first twenty are left: enough. Of the ones on page 2 only two.
    r.mock.page("", 1, 1..=20);
    r.mock.page("", 2, (21..=55).step_by(2).chain([22, 24]));
    r.mock.page("", 3, 60..=79);
    r.mock.page("", 4, 80..=99);
    let p = r.page_for(&child(), 1, None).await.unwrap();
    assert_eq!((p.items.len(), p.next_page), (10, Some(2)));
    let p = r.page_for(&child(), 2, None).await.unwrap();
    assert_eq!((p.items.len(), p.next_page), (12, Some(4)));
    assert!(p.items.iter().all(|i| i.tmdb_id % 2 == 0));
    // Without a limit nothing is lost, and a page is a page.
    let p = r.page(2, None).await;
    assert_eq!((p.items.len(), p.next_page), (20, Some(3)));
}

#[tokio::test]
async fn a_service_narrows_a_popular_row_to_what_it_streams_in_the_country() {
    let r = rig();
    r.mock.page("", 1, 1..=20);
    r.mock.page("8", 1, 101..=103);
    assert_eq!(ids(&r.page(1, Some(8)).await), [101, 102, 103]);
    let query = r.mock.with(|d| d.calls.last().unwrap().1.clone());
    for (k, v) in [
        ("watch_region", "DE"),
        ("with_watch_providers", "8"),
        ("with_watch_monetization_types", "flatrate|free|ads"),
        ("sort_by", "popularity.desc"),
    ] {
        assert!(
            query.contains(&(k.to_owned(), v.to_owned())),
            "{k}: {query:?}"
        );
    }
    // The two lists do not get mixed up.
    assert_eq!(r.page(1, None).await.items.len(), 20);
    // Only popular rows, only a number, only with a country.
    for bad in [0, -8, 99_999_999] {
        let e = r.page_for(&Policy::default(), 1, Some(bad)).await;
        assert!(matches!(e, Err(EngineError::Invalid { .. })), "{e:?}");
    }
    let trend = Slider {
        kind: RowKind::Trending,
        media: None,
        ..popular()
    };
    let e = r
        .svc
        .row_page(&r.admin, &Policy::default(), &trend, 1, Some(8), None)
        .await;
    assert!(matches!(e, Err(EngineError::Invalid { .. })));
    r.mock.with(|d| d.region.clear());
    let e = r.page_for(&Policy::default(), 1, Some(8)).await;
    assert!(matches!(e, Err(EngineError::Invalid { .. })));
}

#[tokio::test]
async fn the_services_stand_in_the_order_of_the_country_and_a_shop_is_left_out() {
    let r = rig();
    r.mock
        .with(|d| d.services = vec![(3, "Shop", 1), (9, "Prime", 2), (8, "Netflix", 0)]);
    r.mock.page("8", 1, [1]);
    r.mock.page("9", 1, [2]);
    assert_eq!(r.names().await, ["Netflix", "Prime"]);
    let asked = r.mock.asked("");
    // The row of a service is there already, and the next look asks nobody.
    assert_eq!(ids(&r.page(1, Some(8)).await), [1]);
    assert_eq!(r.names().await, ["Netflix", "Prime"]);
    assert_eq!(r.mock.asked(""), asked);
    // A country nobody knows: no services, no error.
    r.mock.with(|d| d.region.clear());
    assert!(r.names().await.is_empty());
}

#[tokio::test]
async fn services_and_rows_stay_while_tmdb_is_down() {
    let r = rig();
    r.mock.with(|d| d.services = vec![(8, "Netflix", 0)]);
    r.mock.page("8", 1, [1, 2]);
    r.mock.page("", 1, 1..=20);
    assert_eq!(r.names().await, ["Netflix"]);
    assert_eq!(r.page(1, None).await.items.len(), 20);
    // Three hundred other titles are looked at meanwhile: the first pages stay.
    for page in 2..=140 {
        r.mock.page(
            "",
            page,
            [i64::from(page) * 1_000, i64::from(page) * 1_000 + 2],
        );
    }
    for page in 2..=140 {
        *r.now.lock().unwrap() += 1_000;
        let who = Actor {
            id: Id::from_bytes([page as u8; 16]),
            admin: true,
        };
        let p = r
            .svc
            .row_page(&who, &child(), &popular(), page, None, None)
            .await
            .unwrap();
        assert_eq!(p.items.len(), 2, "{page}");
    }
    r.mock.with(|d| d.down = true);
    *r.now.lock().unwrap() += 3 * 86_400_000;
    assert_eq!(r.names().await, ["Netflix"]);
    assert_eq!(ids(&r.page(1, Some(8)).await), [1, 2]);
    assert_eq!(r.page(1, None).await.items.len(), 20);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        r.names().await,
        ["Netflix"],
        "also after the failed renewal"
    );
}

#[tokio::test]
async fn a_strict_age_limit_reads_on_until_something_is_allowed_or_the_bound_is_reached() {
    let r = rig();
    for p in 1..=5 {
        r.mock
            .page("", p, [i64::from(p) * 10 + 1, i64::from(p) * 10 + 3]);
    }
    r.mock.page("", 6, [100, 102]);
    r.mock.page("", 7, [104]);
    let p = r.page_for(&child(), 1, None).await.unwrap();
    assert_eq!((ids(&p), p.next_page), (vec![100, 102], Some(7)));
    // The same in the middle of the row.
    let p = r.page_for(&child(), 3, None).await.unwrap();
    assert_eq!((ids(&p), p.next_page), (vec![100, 102], Some(7)));

    // Nothing for this person far and wide: one answer does not read the whole list.
    let r = rig();
    for p in 1..=40 {
        r.mock.page("", p, [i64::from(p) * 2 + 1]);
    }
    let p = r.page_for(&child(), 1, None).await.unwrap();
    assert_eq!((ids(&p), p.next_page), (vec![], Some(11)));
    assert_eq!(r.mock.asked("discover/"), 10);
}

#[tokio::test]
async fn all_pages_of_one_way_through_a_row_belong_together() {
    let r = rig();
    r.mock.page("", 1, 1..=20);
    r.mock.page("", 2, 21..=40);
    r.page(1, None).await;
    r.page(2, None).await;
    // Film 21 moves up. The first page is renewed behind the answer this person gets.
    *r.now.lock().unwrap() += 360_000;
    r.mock.page("", 1, (1..=19).chain([21]));
    r.mock.page("", 2, [20].into_iter().chain(22..=40));
    let all = |a: &RowPage, b: &RowPage| {
        let mut all = [ids(a), ids(b)].concat();
        all.sort_unstable();
        all
    };
    let p1 = r.page(1, None).await;
    assert_eq!(ids(&p1), (1..=20).collect::<Vec<_>>());
    tokio::time::sleep(Duration::from_millis(50)).await;
    let p2 = r.page(2, None).await;
    assert_eq!(all(&p1, &p2), (1..=40).collect::<Vec<_>>());
    // The next way through has the new list, on both pages.
    let p1 = r.page(1, None).await;
    assert!(ids(&p1).contains(&21));
    let p2 = r.page(2, None).await;
    assert_eq!(all(&p1, &p2), (1..=40).collect::<Vec<_>>());
}
