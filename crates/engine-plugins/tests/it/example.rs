//! The example plugin as it was built once (`tests/fixtures/watched-films.wasm`): whoever changes the
//! host API sees here that plugins that are out there go on.

use engine_plugins::Limits;
use engine_plugins::host::{Job, Kv, Report, Runtime};
use engine_plugins::net::Allowed;
use engine_plugins::{Action, Doer, Happened, Manifest};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::common::{Notes, http, lines, server, stop};

const FILE: &[u8] = include_bytes!("../fixtures/watched-films.wasm");

/// The film was watched to the end, or it is new.
fn body() -> Value {
    json!({"ItemType": "Movie", "PlayedToCompletion": true, "ItemName": "Example Film", "ItemId": "f1",
        "UserId": "u1", "UserName": "Kim", "ProviderIds": {"Tmdb": "42"}, "UtcTimestamp": "2027-01-01T20:00:00Z"})
}

async fn film(address: &str, kv: Kv) -> Report {
    run(FILE, address, kv).await.0
}

async fn run(file: &[u8], address: &str, kv: Kv) -> (Report, Vec<Action>) {
    let rt = Runtime::new(true).unwrap();
    let m = Manifest::of(file).unwrap();
    let module = rt.compile(file).unwrap();
    let a = address.to_owned();
    let job = Job {
        allowed: Arc::new(Allowed::new(&m, |_| Some((a.clone(), true)))),
        manifest: Arc::new(m),
        happened: Happened {
            body: body(),
            ..stop()
        },
        settings: Arc::new(
            [("address", json!(address)), ("key", json!("k1"))]
                .map(|(k, v)| (k.to_owned(), v))
                .into(),
        ),
        kv: Arc::new(kv),
        on: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    };
    let notes = Arc::new(Notes::default());
    let doer = Arc::clone(&notes) as Arc<dyn Doer>;
    let handle = tokio::runtime::Handle::current();
    let r =
        tokio::task::spawn_blocking(move || rt.run(&module, job, Limits::default(), doer, handle))
            .await
            .unwrap();
    let done = notes
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|d| d.2.clone())
        .collect();
    (r, done)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_example_sends_a_film_and_keeps_what_does_not_arrive() {
    let (away, _, _) = server(http("503 Service Unavailable", "", "")).await;
    let r = film(&format!("{away}/in"), Kv::new()).await;
    assert_eq!(
        (r.result, lines(&r)),
        (Ok(()), vec!["answered 503, kept for later".into()])
    );
    let kv = r.kv.unwrap();
    assert!(kv["waiting"].contains("Example Film"));

    let (url, _, seen) = server(http("204 No Content", "", "")).await;
    let r = film(&format!("{url}/in"), kv).await;
    assert_eq!((r.result, lines(&r)), (Ok(()), vec!["sent: 2".into()]));
    assert_eq!(r.kv.unwrap()["waiting"], "[]");
    let sent = seen.lock().unwrap()[0].clone();
    assert!(
        sent.starts_with("POST /in ") && sent.to_lowercase().contains("authorization: bearer k1"),
        "{sent}"
    );
    let body: Value = serde_json::from_str(sent.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(
        body["films"][1],
        json!({"title": "Example Film", "ids": {"Tmdb": "42"}, "at": "2027-01-01T20:00:00Z"})
    );
}

/// The file of our own list that starts with `name`.
fn ours(name: &str) -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    let list = std::fs::read(dir.join("index.json")).unwrap();
    let list = engine_plugins::source::List::of(&list, true).unwrap();
    let e = list.plugins.iter().find(|e| e.id == name).unwrap();
    std::fs::read(dir.join(&e.file)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn new_by_year_puts_a_new_film_into_its_year() {
    let (r, done) = run(&ours("new-by-year"), "", Kv::new()).await;
    assert_eq!(r.result, Ok(()));
    let collection = "New in 2027".to_owned();
    assert_eq!(done, [Action::AddToCollection { collection }]);
}

#[tokio::test(flavor = "multi_thread")]
async fn milestones_counts_every_film_once_and_tells_at_the_tenth() {
    let file = ours("milestones");
    let kv: Kv = [("u1".to_owned(), r#"{"n":8,"last":"f0"}"#.to_owned())].into();
    let (r, done) = run(&file, "", kv).await;
    let kv = r.kv.unwrap();
    assert!(done.is_empty() && kv["u1"].contains(r#""n":9"#), "{kv:?}");
    // The same film again.
    let (r, done) = run(&file, "", kv).await;
    assert!(done.is_empty() && r.kv.is_none());
    let kv: Kv = [("u1".to_owned(), r#"{"n":9,"last":"f0"}"#.to_owned())].into();
    let text = "Film number 10 watched".to_owned();
    assert_eq!(run(&file, "", kv).await.1, [Action::Notify { text }]);
}
