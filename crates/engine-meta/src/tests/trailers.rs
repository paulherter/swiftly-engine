//! Trailers on the net: out of the one TMDB answer a title asks for anyway.

use super::*;

const VIDEOS: &str = r#"[
  {"key":"teaser_de_1","name":"Teaser","site":"YouTube","type":"Teaser","iso_639_1":"de","official":true},
  {"key":"trailer_en1","name":"Official Trailer","site":"YouTube","type":"Trailer","iso_639_1":"en","official":true},
  {"key":"trailer_fr1","name":"Bande-annonce","site":"YouTube","type":"Trailer","iso_639_1":"fr","official":true},
  {"key":"123456789","name":"Vimeo Trailer","site":"Vimeo","type":"Trailer","iso_639_1":"de","official":true},
  {"key":"trailer_de2","name":"Fan-Trailer","site":"YouTube","type":"Trailer","iso_639_1":"de","official":false},
  {"key":"trailer_de1","name":"Trailer\tDeutsch","site":"YouTube","type":"Trailer","iso_639_1":"de","official":true},
  {"key":"bad&list=x","name":"Bad key","site":"YouTube","type":"Trailer","iso_639_1":"de","official":true}
]"#;

fn movie_with(videos: &str) -> Arc<MockTransport> {
    let body = format!(
        r#"{{"id":603,"title":"Matrix","release_date":"1999-03-30","overview":"Text",
            "videos":{{"results":{videos}}}}}"#
    );
    Arc::new(MockTransport::new().route("/movie/603", 200, &body))
}

fn links(f: &Fix, id: Id) -> Vec<String> {
    MetaRepo::values(&f.store, id, "trailer")
        .unwrap()
        .iter()
        .map(|v| v.split('\t').next().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn trailers_come_with_the_details_request_own_language_first() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "A",
        "Matrix",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    let m = movie_with(VIDEOS);
    let job = MetaJob::new(f.env(), Some(german_client(&m)));
    job.run_item(id).await.unwrap();
    assert_eq!(
        links(&f, id),
        ["trailer_de1", "trailer_de2", "trailer_en1", "trailer_fr1"]
    );
    let asked = seen(&m);
    assert_eq!(asked.len(), 1, "one request per title: {asked:?}");
    assert!(
        asked[0].contains("include_video_language=de%2Cen%2Cnull"),
        "{asked:?}"
    );
    // TMDB took them down: they go. An answer without the part leaves them.
    let gone = movie_with("[]");
    let quiet = Arc::new(MockTransport::new().route(
        "/movie/603",
        200,
        r#"{"id":603,"title":"Matrix","overview":"Text"}"#,
    ));
    let job = MetaJob::new(f.env(), Some(german_client(&quiet)));
    job.run_item(id).await.unwrap();
    assert_eq!(links(&f, id).len(), 4);
    let job = MetaJob::new(f.env(), Some(german_client(&gone)));
    job.run_item(id).await.unwrap();
    assert!(links(&f, id).is_empty());
}

/// A library filled by an older version: its films are due again at once, one time only.
#[tokio::test(flavor = "multi_thread")]
async fn a_library_that_is_already_there_is_asked_again_once() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "A",
        "Matrix",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    let old = Arc::new(MockTransport::new().route(
        "/movie/603",
        200,
        r#"{"id":603,"title":"Matrix","overview":"Text"}"#,
    ));
    MetaJob::new(f.env(), Some(client(&old)))
        .run_item(id)
        .await
        .unwrap();
    let week_ago = NOW - 7 * 24 * 3600 * 1000;
    let due = || MetaRepo::pending_meta(&f.store, &["movie"], week_ago, 10).unwrap();
    assert!(due().is_empty(), "freshly filled, nothing is due");
    assert_eq!(crate::trailers::refresh_for_trailers(&f.env()).unwrap(), 1);
    assert_eq!(due(), [id]);
    let m = movie_with(VIDEOS);
    MetaJob::new(f.env(), Some(client(&m)))
        .run_pending(10, week_ago)
        .await
        .unwrap();
    assert_eq!(links(&f, id)[0], "trailer_en1");
    assert_eq!(crate::trailers::refresh_for_trailers(&f.env()).unwrap(), 0);
    assert!(due().is_empty());
}

/// `<trailer>` of an NFO: Kodi's add-on links and plain YouTube addresses.
#[test]
fn an_nfo_names_its_trailers() {
    let keys = |body: &str| -> Vec<String> {
        let x = format!("<movie><title>T</title>{body}</movie>");
        let p = nfo::parse(x.as_bytes()).unwrap().to_patch();
        p.trailers
            .into_iter()
            .flatten()
            .map(|t| t.key.clone())
            .collect()
    };
    for (link, want) in [
        (
            "plugin://plugin.video.youtube/?action=play_video&amp;videoid=vKQi3bBA1y8",
            Some("vKQi3bBA1y8"),
        ),
        (
            "plugin://plugin.video.youtube/play/?video_id=vKQi3bBA1y8",
            Some("vKQi3bBA1y8"),
        ),
        (
            "https://www.youtube.com/watch?v=vKQi3bBA1y8&amp;t=5",
            Some("vKQi3bBA1y8"),
        ),
        ("http://youtu.be/vKQi3bBA1y8?si=abc", Some("vKQi3bBA1y8")),
        (
            "https://www.youtube-nocookie.com/embed/vKQi3bBA1y8",
            Some("vKQi3bBA1y8"),
        ),
        ("https://evil.example/watch?v=vKQi3bBA1y8", None),
        ("plugin://plugin.video.vimeo/play/?video_id=123456789", None),
        ("/media/film-trailer.mp4", None),
        ("https://youtu.be/", None),
        ("", None),
    ] {
        let got = keys(&format!("<trailer>{link}</trailer>"));
        assert_eq!(got, want.into_iter().collect::<Vec<_>>(), "{link}");
    }
    // More than one, each once.
    let two = "<trailer>https://youtu.be/aaaaaaaaaaa</trailer><trailer>https://youtu.be/bbbbbbbbbbb</trailer>\
               <trailer>https://www.youtube.com/watch?v=aaaaaaaaaaa</trailer>";
    assert_eq!(keys(two), ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
}

/// The trailer of the NFO comes first and takes nothing away from TMDB's; without TMDB it stands alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_trailer_of_the_nfo_stands_before_the_online_ones() {
    let f = Fix::new();
    let (id, dir) = f.add_movie(
        "A",
        "Matrix",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    let nfo = |keys: &[&str]| {
        let t: String = keys
            .iter()
            .map(|k| format!("<trailer>plugin://plugin.video.youtube/?action=play_video&amp;videoid={k}</trailer>"))
            .collect();
        fs::write(
            dir.join("movie.nfo"),
            format!("<movie><title>Matrix</title>{t}</movie>"),
        )
        .unwrap();
    };
    nfo(&["from_the_nfo", "trailer_en1"]);
    MetaJob::<NoNet>::new(f.env(), None)
        .run_item(id)
        .await
        .unwrap();
    assert_eq!(links(&f, id), ["from_the_nfo", "trailer_en1"]);
    let all = [
        "from_the_nfo",
        "trailer_en1",
        "trailer_de1",
        "trailer_de2",
        "trailer_fr1",
    ];
    let m = movie_with(VIDEOS);
    MetaJob::new(f.env(), Some(german_client(&m)))
        .run_item(id)
        .await
        .unwrap();
    assert_eq!(links(&f, id), all);
    let named = MetaRepo::values(&f.store, id, "trailer").unwrap();
    assert_eq!(named[1], "trailer_en1\ten\tOfficial Trailer");
    // An answer that says nothing about trailers takes none away.
    let quiet = Arc::new(MockTransport::new().route(
        "/movie/603",
        200,
        r#"{"id":603,"title":"Matrix","overview":"Text"}"#,
    ));
    MetaJob::new(f.env(), Some(german_client(&quiet)))
        .run_item(id)
        .await
        .unwrap();
    assert_eq!(links(&f, id), all);
}

/// The page of a title that is not here offers the same ones, out of the one answer it asks for.
#[tokio::test]
async fn a_title_that_is_not_here_has_its_trailers_too() {
    let m = movie_with(VIDEOS);
    let film = german_client(&m)
        .discover_detail(engine_domain::requests::RequestKind::Movie, 603)
        .await
        .unwrap();
    let j = serde_json::to_value(film).unwrap();
    let first = serde_json::json!({
        "url": "https://www.youtube.com/watch?v=trailer_de1", "name": "TrailerDeutsch", "language": "de"
    });
    assert_eq!(j["remoteTrailers"][0], first);
    assert_eq!(j["remoteTrailers"].as_array().unwrap().len(), 4);
    let asked = seen(&m);
    assert_eq!(asked.len(), 1, "one request per title: {asked:?}");
    assert!(
        asked[0].contains("include_video_language=de%2Cen%2Cnull"),
        "{asked:?}"
    );
    // Without one the answer says nothing of them.
    let none = movie_with("[]");
    let film = german_client(&none)
        .discover_detail(engine_domain::requests::RequestKind::Movie, 603)
        .await
        .unwrap();
    assert!(
        serde_json::to_value(film)
            .unwrap()
            .get("remoteTrailers")
            .is_none()
    );
}
