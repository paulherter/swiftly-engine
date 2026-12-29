//! The crew and the state of a series, out of the one TMDB answer a title asks for anyway.

use super::*;

const SHOW: &str = r#"{"id":1399,"name":"Show","status":"STATUS","credits":{
  "cast":[{"id":1,"name":"Ann Actor","character":"Lead"}],
  "crew":[
    {"id":7,"name":"Paula Exec","job":"Executive Producer","department":"Production"},
    {"id":2,"name":"Dora Director","job":"Director","department":"Directing"},
    {"id":3,"name":"Nora Novel","job":"Novel","department":"Writing"},
    {"id":4,"name":"Will Writer","job":"Writer","department":"Writing"},
    {"id":4,"name":"Will Writer","job":"Story","department":"Writing"},
    {"id":7,"name":"Paula Exec","job":"Producer","department":"Production"},
    {"id":4,"name":"Will Writer","job":"Co-Producer","department":"Production"},
    {"id":5,"name":"Carl Casting","job":"Casting","department":"Production"},
    {"id":6,"name":"Mia Music","job":"Music Producer","department":"Sound"}MORE]}}"#;

fn show(status: &str, more: &str) -> Arc<MockTransport> {
    let body = SHOW.replace("STATUS", status).replace("MORE", more);
    Arc::new(MockTransport::new().route("/tv/1399", 200, &body))
}

fn series(f: &Fix) -> Id {
    let up = ItemUpsert {
        library: f.lib,
        kind: ItemKind::Series,
        parent: None,
        existing: None,
        logical_key: "series:show".into(),
        content_key: "ck:show".into(),
        title: "Show".into(),
        original_title: None,
        sort_title: "show".into(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![(Provider::Tmdb, "1399".into())],
        files: vec![],
    };
    f.store.upsert_batch(vec![up]).unwrap()[0]
}

#[tokio::test(flavor = "multi_thread")]
async fn producers_and_every_writer_come_with_the_details_request() {
    let f = Fix::new();
    let id = series(&f);
    let m = show("Ended", "");
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let people: Vec<(String, String, Option<String>)> = f
        .store
        .people(id)
        .unwrap()
        .into_iter()
        .map(|p| (p.name, p.kind, p.role))
        .collect();
    let one =
        |n: &str, k: &str, r: Option<&str>| (n.to_owned(), k.to_owned(), r.map(str::to_owned));
    assert_eq!(
        people,
        [
            one("Dora Director", "director", None),
            one("Nora Novel", "writer", Some("Novel")),
            one("Will Writer", "writer", None),
            one("Ann Actor", "actor", Some("Lead")),
            one("Paula Exec", "producer", Some("Executive Producer")),
            one("Will Writer", "producer", Some("Co-Producer")),
        ]
    );
    assert_eq!(seen(&m).len(), 1, "one request per title");
    // A long list of producers is cut.
    let more: String = (100..140)
        .map(|i| {
            format!(r#",{{"id":{i},"name":"P{i}","job":"Producer","department":"Production"}}"#)
        })
        .collect();
    let m = show("Ended", &more);
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let people = f.store.people(id).unwrap();
    assert_eq!(people.iter().filter(|p| p.kind == "producer").count(), 15);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_state_of_a_series_is_kept_in_jellyfins_words() {
    let f = Fix::new();
    let id = series(&f);
    for (tmdb, want) in [
        ("Returning Series", "Continuing"),
        ("Canceled", "Ended"),
        ("Ended", "Ended"),
        // Jellyfin has no word for it: what was known stays.
        ("In Production", "Ended"),
    ] {
        let m = show(tmdb, "");
        let job = MetaJob::new(f.env(), Some(client(&m)));
        job.run_item(id).await.unwrap();
        let kept = MetaRepo::values(&f.store, id, "status").unwrap();
        assert_eq!(kept, [want], "{tmdb}");
    }
}

#[test]
fn an_nfo_names_producers_and_the_state() {
    let x = "<tvshow><title>S</title><status>Continuing</status>\
             <actor><name>A</name></actor>\
             <actor><name>P</name><role>Executive Producer</role><type>Producer</type></actor></tvshow>";
    let p = crate::nfo::parse(x.as_bytes()).unwrap().to_patch();
    let kinds: Vec<_> = p
        .people
        .unwrap()
        .into_iter()
        .map(|c| (c.name, c.kind))
        .collect();
    let one = |n: &str, k: &str| (n.to_owned(), k.to_owned());
    assert_eq!(kinds, [one("A", "actor"), one("P", "producer")]);
    assert_eq!(
        p.series_status,
        Some(engine_domain::SeriesStatus::Continuing)
    );
}
