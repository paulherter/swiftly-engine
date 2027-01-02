//! The music request search: artists and albums from recorded MusicBrainz answers (no network),
//! covers from the Cover Art Archive address, cached answers, the User-Agent and the limits.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::EngineError;
use engine_meta::{MusicBrainzClient, MusicSearch};
use serde_json::json;
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport, MockTransport};

#[derive(Clone)]
struct Shared(Arc<MockTransport>);

impl HttpTransport for Shared {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        self.0.send(r).await
    }
}

const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const GROUP: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";

fn artists() -> String {
    json!({"artists": [
        {"id": ARTIST, "name": "Radiohead", "score": 100, "country": "GB", "disambiguation": ""},
        {"id": "not-an-id", "name": "Broken", "score": 90},
    ]})
    .to_string()
}

fn groups() -> String {
    json!({"release-groups": [
        {"id": GROUP.to_uppercase(), "title": "OK Computer", "primary-type": "Album",
         "first-release-date": "1997-05-21",
         "artist-credit": [{"name": "Radiohead", "artist": {"id": ARTIST, "name": "Radiohead"}}]},
        {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d091", "title": "No credit"},
        {"title": "No id"},
    ]})
    .to_string()
}

fn search(m: &Arc<MockTransport>) -> MusicSearch<Shared> {
    MusicSearch::new(MusicBrainzClient::with_rate(Shared(Arc::clone(m)), 1000))
}

#[tokio::test]
async fn finds_artists_and_albums_with_cover_addresses() {
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, &artists())
            .route("/ws/2/release-group", 200, &groups()),
    );
    let r = search(&m).search_text("  Radiohead ").await.unwrap();
    assert_eq!(r.artists.len(), 1, "an entry without a valid id is dropped");
    assert_eq!(r.artists[0].mbid, ARTIST);
    assert_eq!(r.artists[0].country.as_deref(), Some("GB"));
    assert_eq!(r.artists[0].disambiguation, None, "empty text is no text");
    assert_eq!(r.albums.len(), 2);
    let a = &r.albums[0];
    assert_eq!(a.mbid, GROUP, "ids are lower case");
    assert_eq!(
        (a.title.as_str(), a.artist.as_deref(), a.year),
        ("OK Computer", Some("Radiohead"), Some(1997))
    );
    assert_eq!(a.artist_mbid.as_deref(), Some(ARTIST));
    assert_eq!(a.primary_type.as_deref(), Some("Album"));
    assert_eq!(
        a.cover_url,
        format!("/swiftly/v1/music/cover/release-group/{GROUP}")
    );
    assert_eq!(r.albums[1].artist, None);
    // Names the program, goes to the fixed host over https, asks for JSON.
    for q in m.requests() {
        assert_eq!(q.url.host_str(), Some("musicbrainz.org"));
        assert_eq!(q.url.scheme(), "https");
        assert!(
            q.header("user-agent")
                .unwrap()
                .starts_with("Swiftly-Engine/")
        );
        assert!(q.url.query().unwrap().contains("fmt=json"));
    }
}

#[tokio::test]
async fn the_same_text_is_asked_once_and_syntax_characters_are_escaped() {
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, &artists())
            .route("/ws/2/release-group", 200, &groups()),
    );
    let s = search(&m);
    s.search_text("AC/DC (live)").await.unwrap();
    assert_eq!(m.requests().len(), 2);
    let first = m.requests()[0]
        .url
        .query_pairs()
        .find(|(k, _)| k == "query")
        .unwrap()
        .1
        .into_owned();
    assert_eq!(first, "AC\\/DC \\(live\\)");
    s.search_text("ac/dc   (LIVE)").await.unwrap();
    assert_eq!(m.requests().len(), 2, "answered from the cache");
}

#[tokio::test]
async fn bad_text_and_a_slow_down_answer() {
    let m = Arc::new(MockTransport::new().route("/ws/2/artist", 503, "{}"));
    let s = search(&m);
    for bad in ["", "a", &"x".repeat(101)] {
        assert!(matches!(
            s.search_text(bad).await,
            Err(EngineError::Invalid { .. })
        ));
    }
    assert!(m.requests().is_empty(), "no call for a bad text");
    assert!(matches!(
        s.search_text("Radiohead").await,
        Err(EngineError::Busy { .. })
    ));
}

fn medium(lengths: &[Option<u64>]) -> serde_json::Value {
    json!({"format": "CD", "track-count": lengths.len(),
        "tracks": lengths.iter().map(|l| json!({"length": l, "title": "t"})).collect::<Vec<_>>()})
}

/// Shape of `GET /ws/2/release?release-group=..&inc=recordings+artist-credits`: three official
/// editions (two with 12 tracks, one with a bonus track) and a bootleg that is ignored.
fn releases() -> String {
    let twelve: Vec<Option<u64>> = (0..12).map(|i| Some(200_000 + i * 1000)).collect();
    let mut thirteen = twelve.clone();
    thirteen.push(Some(180_000));
    let mut gap = twelve.clone();
    gap[3] = None;
    let credit = json!([{"name": "Radiohead", "artist": {"id": ARTIST, "name": "Radiohead"}}]);
    json!({"release-count": 4, "releases": [
        {"id": "a", "title": "OK Computer", "status": "Official", "date": "1997-05-21",
         "artist-credit": credit, "media": [medium(&gap)]},
        {"id": "b", "title": "OK Computer", "status": "Official", "date": "1997-06-16",
         "artist-credit": credit, "media": [medium(&twelve)]},
        {"id": "c", "title": "OK Computer", "status": "Official", "date": "2009",
         "artist-credit": credit, "media": [medium(&thirteen)]},
        {"id": "d", "title": "OK Computer", "status": "Bootleg", "date": "1998",
         "artist-credit": credit, "media": [medium(&twelve[..5])]},
    ]})
    .to_string()
}

#[tokio::test]
async fn album_tracks_take_the_usual_edition_and_its_length() {
    use engine_domain::music_requests::MusicAlbumInfo;
    let m = Arc::new(MockTransport::new().route("/ws/2/release", 200, &releases()));
    let t = search(&m).tracks(GROUP).await.unwrap().unwrap();
    assert_eq!((t.track_count, t.year), (12, Some(1997)));
    // The edition with a missing length is skipped; the next 12-track one is summed.
    assert_eq!(t.total_ms, (0..12).map(|i| 200_000 + i * 1000).sum::<u64>());
    assert_eq!(t.artist.as_deref(), Some("Radiohead"));
    let q = m.requests()[0].url.query().unwrap().to_owned();
    assert!(q.contains(&format!("release-group={GROUP}")) && q.contains("inc=recordings"));
    let none = Arc::new(MockTransport::new().route("/ws/2/release", 200, r#"{"releases":[]}"#));
    assert!(search(&none).tracks(GROUP).await.unwrap().is_none());
    assert!(search(&none).tracks("nope").await.unwrap().is_none());
}

const REC: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";

fn recordings() -> String {
    let credit = json!([{"name": "Radiohead", "artist": {"id": ARTIST, "name": "Radiohead"}}]);
    json!({"recordings": [
        {"id": REC.to_uppercase(), "title": "Karma Police", "length": 264000,
         "artist-credit": credit,
         "releases": [
            {"id": "r2", "title": "Bootleg Box", "status": "Bootleg", "date": "1998",
             "release-group": {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d091"}},
            {"id": "r1", "title": "OK Computer", "status": "Official", "date": "1997-05-21",
             "release-group": {"id": GROUP}}]},
        {"id": "not-an-id", "title": "Broken"},
        {"id": "b1a9c0e9-d987-4042-ae91-78d6a3267d70", "title": "No credit", "length": 0},
    ]})
    .to_string()
}

#[tokio::test]
async fn tracks_come_with_their_album_and_are_cached() {
    use engine_domain::music_requests::MusicCatalog;
    let m = Arc::new(MockTransport::new().route("/ws/2/recording", 200, &recordings()));
    let s = search(&m);
    let t = s.search_tracks("karma police").await.unwrap();
    assert_eq!(t.len(), 2, "an entry without a valid id is dropped");
    assert_eq!(t[0].mbid, REC, "ids are lower case");
    assert_eq!(
        (
            t[0].title.as_str(),
            t[0].artist.as_deref(),
            t[0].duration_ms
        ),
        ("Karma Police", Some("Radiohead"), Some(264_000))
    );
    assert_eq!(t[0].artist_mbid.as_deref(), Some(ARTIST));
    // The official release decides the album, not the bootleg.
    assert_eq!(t[0].album_mbid.as_deref(), Some(GROUP));
    assert_eq!(t[0].album_title.as_deref(), Some("OK Computer"));
    assert_eq!(
        t[0].cover_url.as_deref(),
        Some(format!("/swiftly/v1/music/cover/release-group/{GROUP}").as_str())
    );
    assert_eq!((t[1].duration_ms, t[1].album_mbid.clone()), (None, None));
    s.search_tracks("Karma   Police").await.unwrap();
    assert_eq!(m.requests().len(), 1, "answered from the cache");
    assert!(matches!(
        s.search_tracks("a").await,
        Err(EngineError::Invalid { .. })
    ));
}

#[tokio::test]
async fn track_facts_name_the_first_release() {
    use engine_domain::music_requests::MusicAlbumInfo;
    let body = json!({"id": REC, "title": "Karma Police", "length": 264000,
        "first-release-date": "1997-05-26",
        "artist-credit": [{"name": "Radiohead", "artist": {"id": ARTIST, "name": "Radiohead"}}],
        "releases": [{"id": "r1", "title": "OK Computer", "status": "Official", "date": "1997-05-21",
                      "release-group": {"id": GROUP}}]})
    .to_string();
    let m = Arc::new(MockTransport::new().route(&format!("/ws/2/recording/{REC}"), 200, &body));
    let f = search(&m).track_facts(REC).await.unwrap().unwrap();
    assert_eq!(
        (f.title.as_str(), f.artist.as_deref(), f.album.as_deref()),
        ("Karma Police", Some("Radiohead"), Some("OK Computer"))
    );
    assert_eq!((f.year, f.length_ms), (Some(1997), 264_000));
    let gone = Arc::new(MockTransport::new().route(&format!("/ws/2/recording/{REC}"), 404, "{}"));
    assert!(search(&gone).track_facts(REC).await.unwrap().is_none());
    assert!(search(&gone).track_facts("nope").await.unwrap().is_none());
    assert!(gone.requests().len() == 1, "a bad id makes no call");
}

#[tokio::test]
async fn an_album_page_lists_the_usual_edition_with_recording_ids() {
    use engine_domain::music_requests::MusicCatalog;
    let group = json!({"id": GROUP, "title": "OK Computer", "first-release-date": "1997-05-21",
        "artist-credit": [{"name": "Radiohead", "artist": {"id": ARTIST, "name": "Radiohead"}}],
        "releases": []})
    .to_string();
    let rec = |n: u64| json!({"id": format!("b1a9c0e9-d987-4042-ae91-78d6a3267d{n:02}")});
    let tracks: Vec<serde_json::Value> = (0..3)
        .map(|n| json!({"title": format!("Song {n}"), "length": 200_000 + n * 1000, "recording": rec(n)}))
        .collect();
    let rel = json!({"releases": [{"id": "x", "title": "OK Computer", "status": "Official",
        "media": [{"format": "CD", "tracks": tracks}]}]})
    .to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/release-group/{GROUP}"), 200, &group)
            .route("/ws/2/release", 200, &rel),
    );
    let s = search(&m);
    let d = s.album_detail(GROUP).await.unwrap().unwrap();
    assert_eq!(d.album.title, "OK Computer");
    assert_eq!(d.tracks.len(), 3);
    assert_eq!(
        (
            d.tracks[1].number,
            d.tracks[1].disc,
            d.tracks[1].title.as_str()
        ),
        (2, 1, "Song 1")
    );
    assert_eq!(d.tracks[1].duration_ms, Some(201_000));
    assert!(d.tracks[1].mbid.as_deref().unwrap().ends_with("d01"));
    s.album_detail(GROUP).await.unwrap();
    assert_eq!(m.requests().len(), 2, "the second ask comes from the cache");
    let none =
        Arc::new(MockTransport::new().route(&format!("/ws/2/release-group/{GROUP}"), 404, "{}"));
    assert!(search(&none).album_detail(GROUP).await.unwrap().is_none());
}

#[tokio::test]
async fn an_artist_page_lists_albums_newest_first() {
    use engine_domain::music_requests::MusicCatalog;
    let artist = json!({"id": ARTIST, "name": "Radiohead", "country": "GB", "disambiguation": ""})
        .to_string();
    let groups = json!({"release-groups": [
        {"id": GROUP, "title": "OK Computer", "primary-type": "Album", "first-release-date": "1997-05-21"},
        {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d091", "title": "A Moon Shaped Pool",
         "primary-type": "Album", "first-release-date": "2016-05-08"},
        {"title": "No id"}]})
    .to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/artist/{ARTIST}"), 200, &artist)
            .route("/ws/2/release-group", 200, &groups),
    );
    let d = search(&m).artist_detail(ARTIST).await.unwrap().unwrap();
    assert_eq!(d.artist.name, "Radiohead");
    assert_eq!(d.albums.len(), 2);
    assert_eq!(d.albums[0].title, "A Moon Shaped Pool");
    let q = m.requests()[0].url.query().unwrap().to_owned();
    assert!(q.contains(&format!("artist={ARTIST}")));
}

#[tokio::test]
async fn an_artist_page_reads_every_page_of_the_discography() {
    use engine_domain::music_requests::MusicCatalog;
    let artist = json!({"id": ARTIST, "name": "Radiohead"}).to_string();
    let page1 = json!({"release-group-count": 3, "release-groups": [
        {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d091", "title": "Old", "primary-type": "EP",
         "first-release-date": "1992"},
        {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d092", "title": "Newer", "primary-type": "Album",
         "first-release-date": "2001-06-05"}]})
    .to_string();
    let page2 = json!({"release-group-count": 3, "release-groups": [
        {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d093", "title": "Announced", "primary-type": "Album",
         "first-release-date": "2026-12-16"}]})
    .to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/artist/{ARTIST}"), 200, &artist)
            .route("/ws/2/release-group", 200, &page1)
            .route("/ws/2/release-group", 200, &page2),
    );
    let d = search(&m).artist_detail(ARTIST).await.unwrap().unwrap();
    let t: Vec<_> = d.albums.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(t, ["Announced", "Newer", "Old"], "all pages, newest first");
    assert_eq!(d.albums[0].release_date.as_deref(), Some("2026-12-16"));
    assert_eq!(
        d.albums[2].release_date, None,
        "a bare year is no full date"
    );
    assert!(m.requests()[1].url.query().unwrap().contains("offset=2"));
    assert_eq!(m.requests().len(), 3, "page 1, page 2, artist");
}

#[tokio::test]
async fn an_album_that_two_pages_of_the_discography_bring_is_listed_once() {
    use engine_domain::music_requests::MusicCatalog;
    let artist = json!({"id": ARTIST, "name": "Radiohead"}).to_string();
    let album = |n: u32, title: &str, year: &str| {
        json!({"id": format!("9c9f1380-2516-4fc9-a3e6-f9f61941d09{n}"), "title": title,
               "primary-type": "Album", "first-release-date": year})
    };
    // A new album came in between the two answers, so "Middle" slid onto the second page.
    let page1 = json!({"release-group-count": 3, "release-groups": [
        album(1, "Old", "1992"), album(2, "Middle", "2001")]})
    .to_string();
    let page2 = json!({"release-group-count": 4, "release-groups": [
        album(2, "Middle", "2001"), album(3, "New", "2016")]})
    .to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/artist/{ARTIST}"), 200, &artist)
            .route("/ws/2/release-group", 200, &page1)
            .route("/ws/2/release-group", 200, &page2),
    );
    let d = search(&m).artist_detail(ARTIST).await.unwrap().unwrap();
    let t: Vec<_> = d.albums.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(t, ["New", "Middle", "Old"], "each once, newest first");
    assert_eq!(m.requests().len(), 3, "artist, page 1, page 2");
}

#[tokio::test]
async fn an_artist_page_waits_out_one_short_slow_down_and_keeps_the_release_kinds() {
    use engine_domain::music_requests::MusicCatalog;
    let artist = json!({"id": ARTIST, "name": "Radiohead"}).to_string();
    let groups = json!({"release-group-count": 2, "release-groups": [
        {"id": GROUP, "title": "OK Computer", "primary-type": "Album", "secondary-types": [],
         "first-release-date": "1997-05-21"},
        {"id": "9c9f1380-2516-4fc9-a3e6-f9f61941d091", "title": "I Might Be Wrong",
         "primary-type": "Album", "secondary-types": ["Live"], "first-release-date": "2001-11-12"}]})
    .to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/artist/{ARTIST}"), 503, "")
            .route(&format!("/ws/2/artist/{ARTIST}"), 200, &artist)
            .route("/ws/2/release-group", 200, &groups),
    );
    let d = search(&m).artist_detail(ARTIST).await.unwrap().unwrap();
    assert_eq!(m.requests().len(), 3, "the slow-down was asked once more");
    let live = d
        .albums
        .iter()
        .find(|a| a.title == "I Might Be Wrong")
        .unwrap();
    assert_eq!(live.secondary_types, ["Live"]);
    let studio = d.albums.iter().find(|a| a.title == "OK Computer").unwrap();
    assert!(studio.secondary_types.is_empty());
    let v = serde_json::to_value(studio).unwrap();
    assert!(
        v.get("secondaryTypes").is_none(),
        "a studio release has no field"
    );
}

#[tokio::test]
async fn an_artist_page_passes_a_lasting_slow_down_on() {
    use engine_domain::music_requests::MusicCatalog;
    let m = Arc::new(MockTransport::new().route("/ws/2/release-group", 503, ""));
    assert!(matches!(
        search(&m).artist_detail(ARTIST).await,
        Err(EngineError::Busy { .. })
    ));
    assert_eq!(m.requests().len(), 6, "a few tries, not for ever");
}

/// Before, a click on an unknown artist ended in "too many requests" when MusicBrainz was busy twice.
#[tokio::test(start_paused = true)]
async fn an_artist_page_outlasts_a_busy_moment() {
    use engine_domain::music_requests::MusicCatalog;
    let shed = || HttpResponse::new(503, "").with_header("retry-after", "1");
    let mut m = MockTransport::new();
    for _ in 0..5 {
        m = m.route_response("/ws/2/release-group", shed());
    }
    let m = Arc::new(m.route("/ws/2/release-group", 200, &groups()));
    let d = search(&m).artist_detail(ARTIST).await.unwrap();
    assert!(d.is_some_and(|d| !d.albums.is_empty()));
}

/// A MusicBrainz that takes its time and writes down what it was asked. Every artist has two
/// pages of albums, so reading one takes three calls.
#[derive(Clone)]
struct Slow(Arc<Mutex<Vec<String>>>, Duration);

impl Slow {
    fn asked(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl HttpTransport for Slow {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let (path, query) = (r.url.path(), r.url.query().unwrap_or_default());
        let body = match (path, query.contains("query=")) {
            ("/ws/2/artist", _) => artists(),
            ("/ws/2/release-group", true) => groups(),
            ("/ws/2/release-group", false) => {
                let n = u8::from(query.contains("offset=1"));
                json!({"release-group-count": 2, "release-groups": [
                    {"id": format!("9c9f1380-2516-4fc9-a3e6-f9f61941d09{n}"), "title": format!("Album {n}")}]})
                .to_string()
            }
            _ => json!({"id": ARTIST, "name": "Radiohead"}).to_string(),
        };
        self.0.lock().unwrap().push(format!("{path}?{query}"));
        tokio::time::sleep(self.1).await;
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: body.into_bytes(),
            url: None,
        })
    }
}

#[tokio::test]
async fn an_artist_is_read_once_and_to_the_end_also_when_nobody_waits_any_longer() {
    use engine_domain::music_requests::MusicCatalog;
    let t = Slow(Arc::default(), Duration::from_millis(60));
    let s = MusicSearch::new(MusicBrainzClient::with_rate(t.clone(), 1000));
    let short = Duration::from_millis(30);
    let (a, b) = tokio::join!(
        tokio::time::timeout(short, s.artist_detail(ARTIST)),
        tokio::time::timeout(short, s.artist_detail(ARTIST)),
    );
    assert!(a.is_err() && b.is_err(), "both visitors gave up");
    tokio::time::timeout(Duration::from_secs(5), async {
        while t.asked().len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the reading goes on without them");
    let d = s.artist_detail(ARTIST).await.unwrap().unwrap();
    assert_eq!(d.albums.len(), 2);
    assert_eq!(t.asked().len(), 3, "{:?}", t.asked());
}

#[tokio::test]
async fn a_search_goes_ahead_of_the_artists_that_are_being_read() {
    use engine_domain::music_requests::MusicCatalog;
    let t = Slow(Arc::default(), Duration::from_millis(80));
    let s = Arc::new(MusicSearch::new(MusicBrainzClient::with_rate(
        t.clone(),
        20,
    )));
    let reads: Vec<_> = (0..5)
        .map(|n| {
            let s = Arc::clone(&s);
            let id = format!("5b11f4ce-a62d-471e-81fc-a69a8278c7d{n}");
            tokio::spawn(async move { s.artist_detail(&id).await })
        })
        .collect();
    while t.asked().is_empty() {
        tokio::task::yield_now().await;
    }
    let before = t.asked().len();
    s.search_text("Radiohead").await.unwrap();
    let asked = t.asked();
    let ours: Vec<usize> = (before..asked.len())
        .filter(|i| asked[*i].contains("query="))
        .map(|i| i - before)
        .collect();
    // One call may have had its turn already; none comes in between.
    assert!(ours[0] <= 1 && ours[1] == ours[0] + 1, "{asked:#?}");
    for r in reads {
        assert_eq!(r.await.unwrap().unwrap().unwrap().albums.len(), 2);
    }
}

/// One page of a discography that names its artist, as MusicBrainz does; `all`: how many there are.
fn named(from: u32, n: u32, all: u32) -> String {
    let who = json!([
        {"name": "Guest", "artist": {"id": GROUP, "name": "Guest"}},
        {"name": "RH", "artist": {"id": ARTIST, "name": "Radiohead", "country": "GB", "disambiguation": "English band"}}
    ]);
    let list: Vec<_> = (from..from + n)
        .map(|i| {
            json!({"id": format!("9c9f1380-2516-4fc9-a3e6-{i:012}"), "title": format!("Single {i}"),
                   "primary-type": "Single", "artist-credit": who})
        })
        .collect();
    json!({"release-group-count": all, "release-groups": list}).to_string()
}

#[tokio::test]
async fn an_artist_whose_own_address_fails_still_has_a_page() {
    use engine_domain::music_requests::MusicCatalog;
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/artist/{ARTIST}"), 503, "")
            .route("/ws/2/release-group", 200, &named(0, 2, 2)),
    );
    let d = search(&m).artist_detail(ARTIST).await.unwrap().unwrap();
    assert_eq!(
        (d.artist.name.as_str(), d.artist.country.as_deref()),
        ("Radiohead", Some("GB")),
        "their own name, not the one on the cover and not the guest's"
    );
    assert_eq!(d.albums.len(), 2);
}

#[tokio::test]
async fn a_discography_that_broke_off_is_not_taken_for_all_of_it() {
    use engine_domain::music_requests::MusicAlbumInfo;
    let m = Arc::new(
        MockTransport::new()
            .route(
                &format!("/ws/2/artist/{ARTIST}"),
                200,
                &json!({"id": ARTIST, "name": "Radiohead"}).to_string(),
            )
            .route("/ws/2/release-group", 200, &named(0, 100, 142))
            .route("/ws/2/release-group", 500, ""),
    );
    let r = search(&m).artist_albums(ARTIST).await;
    assert!(
        r.is_err(),
        "{} albums went for all",
        r.unwrap().unwrap().albums.len()
    );
}

#[tokio::test]
async fn the_first_albums_come_at_once_and_the_rest_is_there_at_the_next_look() {
    use engine_domain::music_requests::MusicCatalog;
    let dir = tempfile::tempdir().unwrap();
    let on = |m: &Arc<MockTransport>, per_second| {
        MusicSearch::new(MusicBrainzClient::with_rate(
            Shared(Arc::clone(m)),
            per_second,
        ))
        .with_shelf(dir.path().to_path_buf())
    };
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/release-group", 200, &named(0, 100, 142))
            .route("/ws/2/release-group", 200, &named(100, 42, 142)),
    );
    // Two calls a second: the second page takes half a second.
    let s = on(&m, 2);
    let first = s.artist_so_far(ARTIST).await.unwrap().unwrap();
    assert_eq!(first.detail.artist.name, "Radiohead");
    assert_eq!(
        (first.detail.albums.len(), first.whole, first.reading),
        (100, false, true)
    );
    let all = s.artist_detail(ARTIST).await.unwrap().unwrap();
    assert_eq!(all.albums.len(), 142);
    let next = s.artist_so_far(ARTIST).await.unwrap().unwrap();
    assert_eq!(
        (next.detail, next.whole, next.reading),
        (all.clone(), true, false)
    );
    // Also after a restart, and nobody is asked.
    let down = Arc::new(MockTransport::new().route("/ws/2/release-group", 503, ""));
    let kept = on(&down, 1000)
        .artist_so_far(ARTIST)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((kept.detail, kept.whole), (all.clone(), true));
    assert!(down.requests().is_empty());
    // Old: it stands while MusicBrainz is asked, and when that does not answer.
    let file = dir.path().join(format!("{ARTIST}.json"));
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    v["at"] = json!(1);
    std::fs::write(&file, v.to_string()).unwrap();
    let s = on(&down, 1000);
    let old = s.artist_so_far(ARTIST).await.unwrap().unwrap();
    assert_eq!((old.detail, old.whole), (all.clone(), true));
    assert_eq!(s.artist_detail(ARTIST).await.unwrap().unwrap(), all);
    assert!(!down.requests().is_empty());
}

#[tokio::test]
async fn albums_of_a_reading_that_broke_off_are_shown_as_some_and_read_again_later() {
    use engine_domain::music_requests::MusicCatalog;
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/release-group", 200, &named(0, 100, 142))
            .route("/ws/2/release-group", 500, ""),
    );
    let s = search(&m);
    let _ = s.artist_detail(ARTIST).await;
    let n = m.requests().len();
    for _ in 0..3 {
        let some = s.artist_so_far(ARTIST).await.unwrap().unwrap();
        assert_eq!((some.detail.albums.len(), some.whole), (100, false));
    }
    assert_eq!(m.requests().len(), n, "left alone for a moment");
    assert!(s.artist_so_far("../../secret").await.unwrap().is_none());
}

/// Pictures are asked for through a client of their own, as in the server: they have to wait all the same.
#[tokio::test]
async fn the_page_that_is_open_goes_before_the_pictures_on_it() {
    use engine_domain::music_requests::MusicCatalog;
    let t = Slow(Arc::default(), Duration::from_millis(5));
    let dir = tempfile::tempdir().unwrap();
    let pictures = Arc::new(engine_meta::ArtistPictures::new(
        t.clone(),
        dir.path().to_path_buf(),
    ));
    let waiting: Vec<_> = (0..4)
        .map(|n| {
            let pictures = Arc::clone(&pictures);
            let id = format!("5b11f4ce-a62d-471e-81fc-a69a8278c7d{n}");
            tokio::spawn(async move { pictures.picture(&id).await.map(|_| ()) })
        })
        .collect();
    while t.asked().is_empty() {
        tokio::task::yield_now().await;
    }
    let s = MusicSearch::new(MusicBrainzClient::new(t.clone()));
    let before = t.asked().len();
    let page = s.artist_so_far(ARTIST).await.unwrap().unwrap();
    assert_eq!(page.detail.albums.len(), 2);
    let asked = t.asked();
    let between = asked[before..].iter().filter(|a| a.contains("url-rels"));
    // One may have had its turn already.
    assert!(between.count() <= 1, "{asked:#?}");
    for w in waiting {
        w.abort();
    }
}

#[tokio::test]
async fn half_of_a_search_is_shown_when_it_is_there_and_kept_when_the_other_half_fails() {
    use engine_domain::music_requests::MusicCatalog;
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, &artists())
            .route_response(
                "/ws/2/release-group",
                HttpResponse::new(503, "").with_header("retry-after", "60"),
            )
            .route("/ws/2/release-group", 200, &groups()),
    );
    let s = search(&m);
    assert!(s.search_kept("radiohead").is_none());
    let first = s.search_so_far("radiohead").await.unwrap();
    assert_eq!(first.found.artists.len(), 1);
    assert!(!first.whole);
    while s.search_kept("radiohead").is_some() {
        tokio::task::yield_now().await;
    }
    // Only the half that failed is asked again.
    let all = s.search("radiohead").await.unwrap();
    assert_eq!((all.artists.len(), all.albums.len()), (1, 2));
    let paths: Vec<_> = m
        .requests()
        .iter()
        .map(|r| r.url.path().to_owned())
        .collect();
    assert_eq!(
        paths,
        ["/ws/2/artist", "/ws/2/release-group", "/ws/2/release-group"]
    );
    let kept = s.search_kept(" Radiohead ").unwrap();
    assert_eq!((kept.found, kept.whole, kept.reading), (all, true, false));
}

#[tokio::test]
async fn a_search_that_is_shed_is_asked_again_after_the_named_time() {
    let shed = || HttpResponse::new(503, "").with_header("retry-after", "1");
    let m = Arc::new(
        MockTransport::new()
            .route_response("/ws/2/artist", shed())
            .route_response("/ws/2/artist", shed())
            .route("/ws/2/artist", 200, &artists())
            .route("/ws/2/release-group", 200, &groups()),
    );
    let from = std::time::Instant::now();
    let r = search(&m).search_text("Radiohead").await.unwrap();
    assert_eq!((r.artists.len(), r.albums.len()), (1, 2));
    assert!(
        from.elapsed() >= Duration::from_secs(2),
        "the pause is kept"
    );
}

#[tokio::test]
async fn the_page_of_an_album_is_there_after_a_restart() {
    use engine_domain::music_requests::MusicCatalog;
    let dir = tempfile::tempdir().unwrap();
    let on = |m: &Arc<MockTransport>| search(m).with_shelf(dir.path().to_path_buf());
    let group = json!({"id": GROUP, "title": "OK Computer"}).to_string();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/release-group/{GROUP}"), 200, &group)
            .route("/ws/2/release", 200, &releases()),
    );
    let d = on(&m).album_detail(GROUP).await.unwrap().unwrap();
    assert_eq!(d.tracks.len(), 12);
    let down = Arc::new(MockTransport::new());
    assert_eq!(on(&down).album_detail(GROUP).await.unwrap(), Some(d));
    assert!(down.requests().is_empty());
}

/// What looks like a song needs one question for songs and artists.
#[tokio::test]
async fn a_text_that_looks_like_a_song_asks_once_for_songs_and_their_artists() {
    use engine_domain::music_requests::MusicCatalog;
    let song = |n: u32, by: &str, who: u32| {
        serde_json::json!({"id": format!("{n:08x}-1111-4111-8111-111111111111"), "title": "Nothing Else Matters",
            "artist-credit": [{"name": by, "artist": {"name": by, "disambiguation": "a band",
                "id": format!("{who:08x}-1111-4111-8111-111111111111")}}]})
    };
    let songs = serde_json::json!({"count": 3, "recordings":
        [song(1, "Somebody", 8), song(2, "Metallica", 9), song(3, "Metallica", 9)]});
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/recording", 200, &songs.to_string())
            .route("/ws/2/artist", 200, &artists())
            .route("/ws/2/release-group", 200, &groups()),
    );
    let s = search(&m);
    let names = |r: &[engine_domain::music_requests::MusicArtistHit]| {
        r.iter().map(|a| a.name.clone()).collect::<Vec<_>>()
    };
    let r = s.search("nothing else matters metallica").await.unwrap();
    assert_eq!(names(&r.artists), ["Metallica", "Somebody"]);
    assert_eq!(r.albums.len(), 2);
    let asked = |part: &str| {
        m.requests()
            .iter()
            .filter(|r| r.url.path().ends_with(part))
            .count()
    };
    assert_eq!(
        (asked("recording"), asked("artist"), asked("release-group")),
        (1, 0, 1)
    );
    // A typed word that no song and nobody has: the artists are searched as well.
    let r = s.search("nothing else matters radiohead").await.unwrap();
    assert_eq!(names(&r.artists)[0], "Radiohead");
    assert!(asked("artist") >= 1);
}
