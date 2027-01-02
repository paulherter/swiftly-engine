//! META-01..META-17 and IMG-01 (local discovery). No network: recorded TMDB-shaped JSON through `MockTransport`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod crew;
mod parts;
mod posters;
mod trailers;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_db::Store;
use engine_domain::{
    Confidence, DirRef, DirRepo, FileKind, FileUpsert, Id, ImageOwner, ImageRepo, ItemKind,
    ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, MetaPatch, MetaRepo, NewLibrary, Numbers,
    ParentRef, Provider, ProviderRefRepo, SettingRepo,
};
use swiftly_net::redact::Secret;
use swiftly_net::{HttpRequest, HttpResponse, HttpTransport, MockTransport};

use crate::backoff::{MetaState, retry_delay, state_key};
use crate::job::{MetaEnv, MetaJob, NoNet, Outcome};
use crate::local::{Scope, pick_images};
use crate::matcher::{pick, usable_query};
use crate::nfo::{self, NfoError};
use crate::tmdb::{Kind, SearchHit, TmdbClient, TmdbError, parse_details, valid_image_path};

const SEARCH: &str = include_str!("../tests/fixtures/search_movie.json");
const MOVIE: &str = include_str!("../tests/fixtures/movie_603.json");
const ODD: &str = include_str!("../tests/fixtures/movie_odd_date.json");
const FIND: &str = include_str!("../tests/fixtures/find_imdb.json");
const EMPTY: &str = include_str!("../tests/fixtures/search_empty.json");
const TV: &str = include_str!("../tests/fixtures/tv_1396.json");
const EP: &str = include_str!("../tests/fixtures/episode_1396_1_1.json");
const SEASON: &str = include_str!("../tests/fixtures/season_1396_1.json");

const NOW: i64 = 1_800_000_000_000;

#[derive(Clone)]
struct Shared(Arc<MockTransport>);

impl HttpTransport for Shared {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
        self.0.send(r).await
    }
}

fn png_bytes() -> Vec<u8> {
    let mut v = Vec::new();
    let img = image::RgbImage::from_fn(20, 30, |x, y| image::Rgb([x as u8 * 10, y as u8 * 8, 100]));
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
        .unwrap();
    v
}

struct Fix {
    store: Store,
    dir: tempfile::TempDir,
    lib: Id,
}

impl Fix {
    fn new() -> Fix {
        let store = Store::new();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("movies");
        fs::create_dir_all(&root).unwrap();
        let lib = store
            .create(NewLibrary {
                name: "Movies".into(),
                kind: LibraryKind::Movies,
                roots: vec![fs::canonicalize(&root).unwrap()],
                language: None,
                country: None,
                music_enabled: false,
                now: NOW,
            })
            .unwrap()
            .id;
        Fix { store, dir, lib }
    }

    fn env(&self) -> MetaEnv {
        MetaEnv::from_one(
            self.store.clone(),
            self.dir.path().join("cache"),
            Arc::new(|| NOW),
        )
    }

    fn movie_dir(&self, folder: &str) -> PathBuf {
        let p = fs::canonicalize(self.dir.path().join("movies"))
            .unwrap()
            .join(folder);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn add_movie(
        &self,
        folder: &str,
        title: &str,
        year: Option<i32>,
        ids: Vec<(Provider, String)>,
    ) -> (Id, PathBuf) {
        let d = self.movie_dir(folder);
        let file = format!("{folder}.mkv");
        fs::write(d.join(&file), b"x").unwrap();
        let dref = DirRef {
            library: self.lib,
            abs_path: d.clone(),
        };
        DirRepo::upsert(&self.store, &dref, None, 1, 1, 0, 1).unwrap();
        let id = self
            .store
            .upsert_batch(vec![ItemUpsert {
                library: self.lib,
                kind: ItemKind::Movie,
                parent: None,
                existing: None,
                logical_key: format!("movie:{title}:{year:?}"),
                content_key: format!("ck:{folder}"),
                title: title.into(),
                original_title: None,
                sort_title: title.to_lowercase(),
                year,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: ids,
                files: vec![FileUpsert {
                    dir: dref,
                    name: file,
                    size: 1,
                    mtime_ns: 1,
                    created_ms: None,
                    inode: None,
                    kind: FileKind::Video,
                    part_no: None,
                    version_label: None,
                    probe_tier: 0,
                    media: None,
                    existing_file: None,
                }],
            }])
            .unwrap()[0];
        (id, d)
    }

    fn row(&self, id: Id) -> engine_domain::ItemRow {
        self.store.by_id(id).unwrap().unwrap()
    }
}

fn client(m: &Arc<MockTransport>) -> TmdbClient<Shared> {
    TmdbClient::with_rate(
        Shared(Arc::clone(m)),
        Secret::new("eyJsecret.key.123"),
        "en-US",
        "US",
        1000,
    )
}

fn tmdb_mock() -> Arc<MockTransport> {
    Arc::new(
        MockTransport::new()
            .route("/search/movie", 200, SEARCH)
            .route("/movie/603", 200, MOVIE)
            .route("/find/tt0133093", 200, FIND)
            .route_response(
                "/t/p/original/poster603.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            )
            .route_response(
                "/t/p/w1280/back603.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            )
            .route_response(
                "/t/p/w500/logo603.png",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            )
            .route_response(
                "/t/p/w185/keanu.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            ),
    )
}

/// The files behind every picture of these owners.
fn files_of(f: &Fix, owners: &[(ImageOwner, Id)]) -> Vec<PathBuf> {
    owners
        .iter()
        .flat_map(|(o, id)| ImageRepo::list(&f.store, *o, *id).unwrap())
        .map(|i| PathBuf::from(i.path))
        .collect()
}

/// The cache was emptied, the row of the poster stayed. The title
/// counted as done, so nothing asked for the picture again for a week.
#[tokio::test(flavor = "multi_thread")]
async fn tmdb_pictures_come_back_when_the_cache_was_emptied() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "The Matrix [tmdbid-603]",
        "The Matrix",
        None,
        vec![(Provider::Tmdb, "603".into())],
    );
    MetaJob::new(f.env(), Some(client(&tmdb_mock())))
        .run_item(id)
        .await
        .unwrap();
    let mut owners = vec![(ImageOwner::Item, id)];
    owners.extend(
        f.store
            .people(id)
            .unwrap()
            .iter()
            .map(|p| (ImageOwner::Person, p.person_id)),
    );
    let files = files_of(&f, &owners);
    assert_eq!(files.len(), 4, "poster, backdrop, logo, one portrait");
    fs::remove_dir_all(f.dir.path().join("cache")).unwrap();

    // The next start: no title is due, the pictures are fetched all the same, and only they.
    let m = tmdb_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    let week = 7 * 24 * 3600 * 1000;
    assert!(job.run_pending(10, NOW - week).await.unwrap().is_empty());
    while job.restore_pictures(2).await.unwrap() {}
    for p in &files {
        assert!(p.is_file(), "{} is still missing", p.display());
    }
    assert_eq!(m.requests().len(), 4);
    // Nothing is missing any more: nothing is asked.
    assert!(!job.restore_pictures(2).await.unwrap());
    // Emptied once more while the server runs.
    fs::remove_dir_all(f.dir.path().join("cache")).unwrap();
    while job.restore_pictures(2).await.unwrap() {}
    assert!(files.iter().all(|p| p.is_file()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_picture_waits_for_tmdb_and_is_replaced_when_tmdb_dropped_it() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "The Matrix [tmdbid-603]",
        "The Matrix",
        None,
        vec![(Provider::Tmdb, "603".into())],
    );
    MetaJob::new(f.env(), Some(client(&tmdb_mock())))
        .run_item(id)
        .await
        .unwrap();
    let poster = || {
        ImageRepo::list(&f.store, ImageOwner::Item, id)
            .unwrap()
            .into_iter()
            .find(|i| i.kind == "primary")
            .unwrap()
    };
    let good = poster();
    fs::remove_file(&good.path).unwrap();
    // TMDB is down: asked once, then left alone for ten minutes, then it is back.
    let m = Arc::new(
        MockTransport::new()
            .route("/t/p/original/poster603.jpg", 503, "")
            .route_response(
                "/t/p/original/poster603.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            ),
    );
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let mut env = f.env();
    env.clock = {
        let c = Arc::clone(&clock);
        Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst))
    };
    let job = MetaJob::new(env, Some(client(&m)));
    for _ in 0..3 {
        assert!(!job.restore_pictures(5).await.unwrap());
    }
    assert_eq!(m.requests().len(), 1);
    assert!(!Path::new(&good.path).is_file());
    clock.fetch_add(11 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    job.restore_pictures(5).await.unwrap();
    assert!(Path::new(&good.path).is_file());

    // TMDB no longer has the stored picture: the title takes the one TMDB names now.
    let old = Path::new(&good.path).with_file_name("dropped.jpg");
    ImageRepo::set(
        &f.store,
        engine_domain::ImageRow {
            path: old.to_string_lossy().into_owned(),
            ..good.clone()
        },
    )
    .unwrap();
    let m = Arc::new(
        MockTransport::new()
            .route("/t/p/original/dropped.jpg", 404, "")
            .route("/movie/603", 200, MOVIE)
            .route_response(
                "/t/p/original/poster603.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            ),
    );
    let job = MetaJob::new(f.env(), Some(client(&m)));
    while job.restore_pictures(5).await.unwrap() {}
    assert_eq!(poster().path, good.path);
}

/// Answers for "The Matrix" whose poster and title answer as given, one after the other.
fn matrix_mock(title: &[u16], poster: &[u16]) -> Arc<MockTransport> {
    let png = |s: u16| HttpResponse::new(s, png_bytes()).with_header("content-type", "image/png");
    let mut m = MockTransport::new();
    for s in title {
        m = m.route("/movie/603", *s, MOVIE);
    }
    for s in poster {
        m = m.route_response("/t/p/original/poster603.jpg", png(*s));
    }
    for p in ["w1280/back603.jpg", "w500/logo603.png", "w185/keanu.jpg"] {
        m = m.route_response(&format!("/t/p/{p}"), png(200));
    }
    Arc::new(m)
}

fn add_matrix(f: &Fix) -> Id {
    let ids = vec![(Provider::Tmdb, "603".into())];
    f.add_movie("The Matrix [tmdbid-603]", "The Matrix", None, ids)
        .0
}

fn has_poster(f: &Fix, id: Id) -> bool {
    ImageRepo::list(&f.store, ImageOwner::Item, id)
        .unwrap()
        .iter()
        .any(|i| i.kind == "primary" && Path::new(&i.path).is_file())
}

/// A job whose clock the test moves.
fn job_at(
    f: &Fix,
    m: &Arc<MockTransport>,
    clock: &Arc<std::sync::atomic::AtomicI64>,
) -> MetaJob<Shared> {
    let mut env = f.env();
    let c = Arc::clone(clock);
    env.clock = Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst));
    MetaJob::new(env, Some(client(m)))
}

const ELEVEN_MINUTES: i64 = 11 * 60 * 1000;

#[tokio::test(flavor = "multi_thread")]
async fn a_new_title_gets_its_picture_ten_minutes_after_tmdb_failed() {
    // Only the picture failed, or already the title itself.
    let cases: [(&[u16], &[u16]); 2] = [(&[200], &[503, 200]), (&[503, 200], &[200])];
    for (title, poster) in cases {
        let f = Fix::new();
        let id = add_matrix(&f);
        let m = matrix_mock(title, poster);
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
        let job = job_at(&f, &m, &clock);
        job.run_item(id).await.unwrap();
        assert!(!has_poster(&f, id));
        let asked = m.requests().len();
        assert!(!job.restore_pictures(5).await.unwrap());
        assert_eq!(m.requests().len(), asked, "not at once");
        clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
        while job.restore_pictures(5).await.unwrap() {}
        assert!(has_poster(&f, id), "title {title:?}, poster {poster:?}");
        assert!(f.row(id).overview.is_some());
        let asked = m.requests().len();
        clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
        while job.restore_pictures(5).await.unwrap() {}
        assert_eq!(m.requests().len(), asked, "done is done");
    }
}

/// While a NAS without a clock battery is years ahead no certificate is valid: every question to
/// TMDB fails. The waiting times of those minutes must not hold when the clock is right again.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_while_the_clock_ran_ahead_does_not_block_a_title_for_years() {
    const TEN_YEARS: i64 = 3650 * 24 * 3600 * 1000;
    for by_hand in [true, false] {
        let f = Fix::new();
        let id = add_matrix(&f);
        let m = matrix_mock(&[503, 200], &[200]);
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW + TEN_YEARS));
        job_at(&f, &m, &clock).run_item(id).await.unwrap();
        assert!(f.row(id).overview.is_none());
        // The clock is right again, also after a restart.
        clock.store(NOW, std::sync::atomic::Ordering::SeqCst);
        let job = job_at(&f, &m, &clock);
        if by_hand {
            job.run_item(id).await.unwrap();
        } else {
            while job.restore_pictures(5).await.unwrap() {}
        }
        assert!(f.row(id).overview.is_some(), "by hand: {by_hand}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn while_tmdb_is_down_one_title_is_asked_in_ten_minutes() {
    let f = Fix::new();
    add_matrix(&f);
    f.add_movie(
        "Other [tmdbid-604]",
        "Other",
        None,
        vec![(Provider::Tmdb, "604".into())],
    );
    let m = Arc::new(MockTransport::new().route("/movie/603", 503, "{}").route(
        "/movie/604",
        503,
        "{}",
    ));
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let job = job_at(&f, &m, &clock);
    job.run_pending(10, NOW).await.unwrap();
    assert_eq!(m.requests().len(), 2);
    clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..5 {
        assert!(!job.restore_pictures(5).await.unwrap());
    }
    assert_eq!(m.requests().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn titles_that_always_fail_do_not_hold_up_the_others() {
    let f = Fix::new();
    let png = |s: u16| HttpResponse::new(s, png_bytes()).with_header("content-type", "image/png");
    let mut m = MockTransport::new();
    let mut ids = Vec::new();
    let cases: [(&str, &[u16]); 4] = [
        ("701", &[500]),
        ("702", &[500]),
        ("703", &[500, 200]),
        ("704", &[500]),
    ];
    for (n, answers) in cases {
        let movie = MOVIE
            .replace("603", n)
            .replace("tt0133093", &format!("tt0133{n}"));
        m = m.route(&format!("/movie/{n}"), 200, &movie);
        for s in answers {
            m = m.route_response(&format!("/t/p/original/poster{n}.jpg"), png(*s));
        }
        let provider = vec![(Provider::Tmdb, n.to_owned())];
        ids.push(f.add_movie(n, n, None, provider).0);
    }
    let m = Arc::new(m);
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let job = job_at(&f, &m, &clock);
    job.run_pending(10, NOW).await.unwrap();
    assert!(!has_poster(&f, ids[2]));
    // One failure per round at most: the good one has its turn in the fourth round at the latest.
    for _ in 0..4 {
        clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
        while job.restore_pictures(5).await.unwrap() {}
    }
    assert!(has_poster(&f, ids[2]));
}

/// Never answers for a picture: the server is stopped while it waits.
#[derive(Clone)]
struct NoPictures(Arc<MockTransport>);

impl HttpTransport for NoPictures {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
        if r.url.path().starts_with("/t/p/") {
            std::future::pending::<()>().await;
        }
        self.0.send(r).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_first_picture_survives_a_restart() {
    for stopped_meanwhile in [false, true] {
        let f = Fix::new();
        let id = add_matrix(&f);
        if stopped_meanwhile {
            let t = NoPictures(matrix_mock(&[200], &[200]));
            let c = TmdbClient::with_rate(t, Secret::new("eyJsecret.key.123"), "en-US", "US", 1000);
            let job = MetaJob::new(f.env(), Some(c));
            let run = tokio::time::timeout(std::time::Duration::from_secs(2), job.run_item(id));
            assert!(run.await.is_err(), "stopped while the picture was loading");
        } else {
            let job = MetaJob::new(f.env(), Some(client(&matrix_mock(&[200], &[503]))));
            job.run_item(id).await.unwrap();
        }
        assert!(f.row(id).overview.is_some() && !has_poster(&f, id));

        let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW + ELEVEN_MINUTES));
        let job = job_at(&f, &matrix_mock(&[200], &[200]), &clock);
        while job.restore_pictures(5).await.unwrap() {}
        assert!(has_poster(&f, id), "stopped meanwhile: {stopped_meanwhile}");
        // The start after that has nothing left to do.
        let m = matrix_mock(&[200], &[200]);
        let job = job_at(&f, &m, &clock);
        while job.restore_pictures(5).await.unwrap() {}
        assert!(m.requests().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_title_without_a_picture_at_tmdb_is_not_asked_again() {
    let f = Fix::new();
    let id = add_matrix(&f);
    let m = matrix_mock(&[200], &[404]);
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let job = job_at(&f, &m, &clock);
    job.run_item(id).await.unwrap();
    assert!(!has_poster(&f, id));
    let asked = m.requests().len();
    clock.fetch_add(ELEVEN_MINUTES, std::sync::atomic::Ordering::SeqCst);
    while job.restore_pictures(5).await.unwrap() {}
    let restarted = job_at(&f, &m, &clock);
    while restarted.restore_pictures(5).await.unwrap() {}
    assert_eq!(m.requests().len(), asked);
}

fn seen(m: &MockTransport) -> Vec<String> {
    m.requests().iter().map(|r| format!("{r:?}")).collect()
}

const NFO_MOVIE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<movie><title>Der Film</title><originaltitle>The Film</originaltitle><year>2001</year><premiered>2001-02-03</premiered>
<plot>Plot &amp; more &#233;</plot><runtime>95</runtime><mpaa>FSK 12</mpaa><rating>7.5</rating>
<genre>Drama</genre><genre>Crime / Thriller</genre><studio>S1</studio><director>Dir One</director><credits>Wri One</credits>
<tmdbid>603</tmdbid><uniqueid type="imdb">tt0133093</uniqueid><set><name>Film Collection</name></set>
<thumb>http://evil.example/p.jpg</thumb><fanart><thumb>http://evil.example/f.jpg</thumb></fanart>
<actor><name>Act One</name><role>Hero</role><thumb>http://evil.example/a.jpg</thumb></actor><actor><name>Act Two</name></actor></movie>"#;

// ---- META-04, 05, 13: NFO

#[test]
fn meta04_nfo_kinds_parse() {
    let n = nfo::parse(NFO_MOVIE.as_bytes()).unwrap();
    assert_eq!(n.kind, Some(nfo::NfoKind::Movie));
    assert_eq!(n.title.as_deref(), Some("Der Film"));
    assert_eq!(n.plot.as_deref(), Some("Plot & more \u{e9}"));
    assert_eq!(
        (n.year, n.runtime_min, n.rating),
        (Some(2001), Some(95), Some(7.5))
    );
    assert_eq!(n.genres, ["Drama", "Crime", "Thriller"]);
    assert_eq!(
        n.actors,
        [
            ("Act One".into(), Some("Hero".into())),
            ("Act Two".into(), None)
        ]
    );
    assert!(
        n.ids.contains(&(Provider::Tmdb, "603".into()))
            && n.ids.contains(&(Provider::Imdb, "tt0133093".into()))
    );
    assert_eq!(n.collection.as_deref(), Some("Film Collection"));
    let p = n.to_patch();
    assert_eq!(p.premiere_at, Some(981_158_400_000));
    assert_eq!(p.runtime_ms, Some(95 * 60_000));

    let show = nfo::parse(b"<tvshow><title>Show</title><year>2010</year><uniqueid type=\"tvdb\" default=\"true\">81189</uniqueid></tvshow>").unwrap();
    assert_eq!(show.kind, Some(nfo::NfoKind::TvShow));
    assert_eq!(show.ids, [(Provider::Tvdb, "81189".into())]);
    let ep = nfo::parse(b"<episodedetails><title>Pilot</title><season>1</season><episode>2</episode><aired>2008-01-20</aired></episodedetails>").unwrap();
    assert_eq!((ep.season, ep.episode), (Some(1), Some(2)));
    let album = nfo::parse(b"<album><title>Rec</title><artist>Band</artist><year>1999</year><genre>Rock</genre><review>Good</review><musicbrainzalbumid>abc-123</musicbrainzalbumid></album>").unwrap();
    assert_eq!(
        (album.artist.as_deref(), album.plot.as_deref()),
        (Some("Band"), Some("Good"))
    );
    assert_eq!(album.ids, [(Provider::MusicBrainz, "abc-123".into())]);
    let artist =
        nfo::parse(b"<artist><name>Band</name><biography>Bio</biography></artist>").unwrap();
    assert_eq!(
        (artist.title.as_deref(), artist.plot.as_deref()),
        (Some("Band"), Some("Bio"))
    );
}

#[test]
fn meta05_doctype_and_entities_are_refused() {
    let xxe = br#"<?xml version="1.0"?><!DOCTYPE movie [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><movie><title>&xxe;</title></movie>"#;
    assert_eq!(nfo::parse(xxe), Err(NfoError::Doctype));
    let mut bomb = String::from("<?xml version=\"1.0\"?><!DOCTYPE lolz [<!ENTITY lol \"lol\">");
    for i in 0..9 {
        let prev = if i == 0 {
            "&lol;".to_owned()
        } else {
            format!("&lol{};", i - 1)
        };
        bomb.push_str(&format!("<!ENTITY lol{i} \"{}\">", prev.repeat(10)));
    }
    bomb.push_str("]><movie><title>&lol8;</title></movie>");
    assert_eq!(nfo::parse(bomb.as_bytes()), Err(NfoError::Doctype));
    // an undefined entity in a document without DOCTYPE is dropped, not resolved
    let n = nfo::parse(b"<movie><title>A&custom;B</title></movie>").unwrap();
    assert_eq!(n.title.as_deref(), Some("AB"));
}

#[test]
fn meta13_size_depth_and_count_caps() {
    let big = format!(
        "<movie><plot>{}</plot></movie>",
        "x".repeat(nfo::MAX_BYTES + 1)
    );
    assert_eq!(nfo::parse(big.as_bytes()), Err(NfoError::TooBig));
    let deep = format!("<movie>{}{}</movie>", "<a>".repeat(100), "</a>".repeat(100));
    assert_eq!(nfo::parse(deep.as_bytes()), Err(NfoError::TooDeep));
    let many = format!(
        "<movie>{}</movie>",
        "<genre>g</genre>".repeat(nfo::MAX_ELEMENTS + 5)
    );
    assert_eq!(nfo::parse(many.as_bytes()), Err(NfoError::TooMany));
    assert_eq!(
        nfo::parse(b"<html><title>x</title></html>"),
        Err(NfoError::UnknownRoot)
    );
    assert_eq!(
        nfo::parse(b"<movie><title>x</movie>"),
        Err(NfoError::Malformed)
    );
    let lots = format!(
        "<movie>{}</movie>",
        "<genre>g</genre>".repeat(1000).replace("g<", "g1<")
    );
    assert!(nfo::parse(lots.as_bytes()).unwrap().genres.len() <= nfo::MAX_LIST);
}

// ---- META-03, 08, 09: matcher and backoff

fn hit(id: i64, t: &str, y: i32, pop: f64) -> SearchHit {
    SearchHit {
        id,
        title: t.into(),
        original_title: None,
        year: Some(y),
        popularity: pop,
    }
}

#[test]
fn meta03_title_year_matching() {
    let hits = vec![
        hit(1, "The Matrix", 1993, 90.0),
        hit(2, "The Matrix", 1999, 10.0),
        hit(3, "Matrix Reloaded", 2003, 99.0),
    ];
    assert_eq!(pick(&hits, "The Matrix", Some(1999)).unwrap().id, 2);
    assert_eq!(pick(&hits, "the matrix", Some(1998)).unwrap().id, 2); // off by one is still ok
    assert_eq!(pick(&hits, "The Matrix", Some(1980)), None); // wrong year: no match (jellyfin 15525)
    assert_eq!(pick(&hits, "The Matrix", None).unwrap().id, 1); // tie: popularity
    assert_eq!(pick(&hits, "Something Else", Some(1999)), None);
}

#[test]
fn meta08_format_words_are_no_queries() {
    for w in ["ogg", "MKV", "flac", " mp3 ", "", "a", "-"] {
        assert!(!usable_query(w), "{w:?}");
    }
    assert!(usable_query("Ogg Vorbis Tales"));
    assert!(usable_query("It"));
}

#[test]
fn meta09_backoff_schedule() {
    let h = |n| retry_delay(n).as_secs() / 3600;
    assert_eq!([h(1), h(2), h(3), h(4), h(9)], [1, 6, 24, 168, 168]);
    let s = MetaState::default().after_failure(0, None);
    assert_eq!((s.failures, s.not_before_ms), (1, 3_600_000));
    let s = s.after_failure(0, Some(std::time::Duration::from_secs(10 * 3600)));
    assert_eq!(s.not_before_ms, 10 * 3_600_000); // Retry-After longer than the schedule wins
    assert!(MetaState::after_no_match(0).negative);
}

// ---- META-06, 16: provider JSON

#[test]
fn meta06_odd_date_drops_the_field_not_the_item() {
    let v: serde_json::Value = serde_json::from_str(ODD).unwrap();
    let d = parse_details(Kind::Movie, &v, "US");
    assert_eq!(d.patch.title.as_deref(), Some("Odd Date Movie"));
    assert_eq!(d.patch.premiere_at, None);
    assert_eq!(d.patch.community_rating, None);
    assert_eq!(d.patch.genres, Some(vec!["Drama".into()]));
    assert_eq!(d.poster, None); // protocol-relative URL is not a plain image path
    assert!(
        crate::date::parse_date_ms("2020-02-30").is_none()
            && crate::date::parse_date_ms("2020-02-29").is_some()
    );
}

#[test]
fn meta16_foreign_image_paths_are_never_urls() {
    for p in [
        "http://evil.example/x.jpg",
        "//evil.example/x.jpg",
        "/../x.jpg",
        "/a/b.jpg",
        "/x.svg",
        "x.jpg",
        "/x.jpg?u=http://e",
    ] {
        assert!(!valid_image_path(p), "{p}");
        assert!(crate::tmdb::image_url("w500", p).is_none());
    }
    assert!(valid_image_path("/abc_DEF-1.jpg"));
    let v: serde_json::Value = serde_json::from_str(MOVIE).unwrap();
    let d = parse_details(Kind::Movie, &v, "US");
    let fish = d
        .patch
        .people
        .unwrap()
        .into_iter()
        .find(|p| p.name == "Laurence Fishburne")
        .unwrap();
    assert_eq!(fish.profile, None); // foreign host in the JSON: dropped
    assert_eq!(d.patch.official_rating.as_deref(), Some("R"));
    assert_eq!(d.patch.collection.unwrap().tmdb_id, "2344"); // META-12
    assert_eq!(d.logo.as_deref(), Some("/logo603.png"));
}

#[tokio::test]
async fn meta16b_client_refuses_other_hosts() {
    let m = tmdb_mock();
    let c = client(&m);
    let u = swiftly_net::Url::parse("https://evil.example/3/movie/1").unwrap();
    assert_eq!(c.get_for_test(u).await, Err(TmdbError::HostNotAllowed));
    let u = swiftly_net::Url::parse("http://api.themoviedb.org/3/movie/1").unwrap();
    assert_eq!(c.get_for_test(u).await, Err(TmdbError::HostNotAllowed));
    assert!(m.requests().is_empty());
}

#[test]
fn meta15_key_never_prints() {
    let m = tmdb_mock();
    let c = client(&m);
    assert!(!format!("{c:?}").contains("eyJsecret.key.123"));
    let u = swiftly_net::Url::parse("https://api.themoviedb.org/3/x?api_key=eyJsecret.key.123")
        .unwrap();
    assert!(!swiftly_net::redact::url(&u).contains("eyJsecret.key.123"));
}

// ---- jobs

#[tokio::test(flavor = "multi_thread")]
async fn meta01_no_key_uses_the_nfo_and_makes_no_call() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Der Film (2001)", "Der Film", Some(2001), vec![]);
    fs::write(dir.join("Der Film (2001).nfo"), NFO_MOVIE).unwrap();
    let job = MetaJob::<NoNet>::new(f.env(), None);
    let out = job.run_item(id).await.unwrap();
    let Outcome::Updated { fields, online } = out else {
        panic!("{out:?}")
    };
    assert!(!online);
    for want in [
        "overview",
        "genres",
        "people",
        "community_rating",
        "official_rating",
    ] {
        assert!(fields.iter().any(|x| x == want), "{want} in {fields:?}");
    }
    let r = f.row(id);
    assert_eq!(r.overview.as_deref(), Some("Plot & more \u{e9}"));
    assert_eq!(r.official_rating.as_deref(), Some("FSK 12"));
    assert!(r.metadata_at.is_some());
    assert_eq!(
        f.store.values(id, "genre").unwrap(),
        ["Drama", "Crime", "Thriller"]
    );
    assert_eq!(f.store.people(id).unwrap().len(), 4);
    assert!(r.provider_ids.contains(&(Provider::Tmdb, "603".into())));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tags_of_an_nfo_stand_beside_the_others_and_go_with_the_file() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Der Film (2001)", "Der Film", Some(2001), vec![]);
    let write = |tags: &[&str]| {
        let tags: String = tags.iter().map(|t| format!("<tag>{t}</tag>")).collect();
        let nfo = format!("<movie><title>Der Film</title>{tags}</movie>");
        fs::write(dir.join("Der Film (2001).nfo"), nfo).unwrap();
    };
    let job = MetaJob::<NoNet>::new(f.env(), None);
    let tags = || f.store.values(id, "tag").unwrap();
    // One that came from somewhere else, for instance with the move from another server.
    let other = MetaPatch {
        tags: Some(vec!["Ab 18".into()]),
        ..MetaPatch::default()
    };
    f.store.apply_meta(id, other, 1).unwrap();
    write(&["Horror", " horror ", "ab 18"]);
    job.read_first(&[id]).unwrap();
    assert_eq!(tags(), ["Ab 18", "Horror"]);
    // The normal run says the same.
    job.run_item(id).await.unwrap();
    assert_eq!(tags(), ["Ab 18", "Horror"]);
    write(&["Family"]);
    job.run_item(id).await.unwrap();
    assert_eq!(tags(), ["Ab 18", "Family"]);
    // A file that can not be read, or none at all, opens nothing.
    fs::write(dir.join("Der Film (2001).nfo"), "<movie><tag>").unwrap();
    job.run_item(id).await.unwrap();
    assert_eq!(tags(), ["Ab 18", "Family"]);
    // What somebody set by hand stays.
    let edit = MetaPatch {
        tags: Some(vec!["Mine".into()]),
        ..MetaPatch::default()
    };
    f.store.edit_meta(id, edit, vec![], 2).unwrap();
    write(&["Horror"]);
    job.run_item(id).await.unwrap();
    assert_eq!(tags(), ["Mine"]);
}

#[test]
fn an_album_has_its_tags_as_styles() {
    let n = nfo::parse(b"<album><title>x</title><style>Live</style><tag>Kids</tag></album>");
    assert_eq!(n.unwrap().tags, ["Live", "Kids"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn meta14_urls_in_the_nfo_are_never_fetched() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Film (2001)", "Film", Some(2001), vec![]);
    fs::write(dir.join("Film (2001).nfo"), NFO_MOVIE).unwrap();
    let m = tmdb_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    assert!(seen(&m).iter().all(|r| !r.contains("evil.example")));
}

#[tokio::test(flavor = "multi_thread")]
async fn meta02_id_in_the_name_skips_the_search() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "The Matrix [tmdbid-603]",
        "The Matrix",
        None,
        vec![(Provider::Tmdb, "603".into())],
    );
    let m = tmdb_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    let out = job.run_item(id).await.unwrap();
    assert!(
        matches!(out, Outcome::Updated { online: true, .. }),
        "{out:?}"
    );
    let reqs = seen(&m);
    assert!(reqs.iter().all(|r| !r.contains("/search/")), "{reqs:?}");
    assert!(reqs.iter().any(|r| r.contains("/movie/603")));
    let r = f.row(id);
    assert_eq!(r.title, "The Matrix");
    assert_eq!(r.community_rating, Some(8.2));
    assert_eq!(r.runtime_ms, Some(136 * 60_000));
    assert_eq!(
        f.store.values(id, "genre").unwrap(),
        ["Action", "Science Fiction"]
    );
    assert_eq!(f.store.values(id, "studio").unwrap().len(), 2);
    assert!(
        r.provider_ids
            .contains(&(Provider::Imdb, "tt0133093".into()))
    );
    // images downloaded and stored with blurhash
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    for k in ["primary", "backdrop", "logo"] {
        let i = imgs
            .iter()
            .find(|i| i.kind == k)
            .unwrap_or_else(|| panic!("{k}"));
        assert_eq!((i.source.as_str(), i.width), ("tmdb", Some(20)));
        assert!(i.blurhash.is_some() && Path::new(&i.path).is_file());
    }
    // META-12: the collection exists and holds the movie
    let coll = f
        .store
        .query(&engine_domain::ItemQuery {
            kinds: vec![ItemKind::Collection],
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(coll.items.len(), 1);
    assert_eq!(coll.items[0].title, "The Matrix Collection");
    // people with a portrait
    let keanu = f
        .store
        .people(id)
        .unwrap()
        .into_iter()
        .find(|p| p.name == "Keanu Reeves")
        .unwrap();
    assert_eq!(
        ImageRepo::list(&f.store, ImageOwner::Person, keanu.person_id)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn meta03b_title_and_year_search_picks_the_right_id() {
    let f = Fix::new();
    let (id, _) = f.add_movie("The Matrix (1999)", "The Matrix", Some(1999), vec![]);
    let m = tmdb_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let refs = ProviderRefRepo::list(&f.store, id).unwrap();
    let t = refs.iter().find(|r| r.provider == Provider::Tmdb).unwrap();
    assert_eq!((t.external_id.as_str(), t.confidence), ("603", Some(0.9)));
}

#[tokio::test(flavor = "multi_thread")]
async fn meta02b_imdb_id_goes_through_find() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "M {imdb-tt0133093}",
        "M",
        None,
        vec![(Provider::Imdb, "tt0133093".into())],
    );
    let m = tmdb_mock();
    MetaJob::new(f.env(), Some(client(&m)))
        .run_item(id)
        .await
        .unwrap();
    let reqs = seen(&m);
    assert!(
        reqs.iter().any(|r| r.contains("/find/tt0133093"))
            && reqs.iter().all(|r| !r.contains("/search/"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn meta07_locked_fields_survive_a_refresh() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "The Matrix (1999)",
        "My Own Title",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    f.store
        .apply_meta(
            id,
            MetaPatch {
                overview: Some("Mine".into()),
                title: Some("My Own Title".into()),
                ..Default::default()
            },
            1,
        )
        .unwrap();
    f.store
        .set_locked_fields(id, vec!["title".into(), "overview".into(), "genres".into()])
        .unwrap();
    let m = tmdb_mock();
    MetaJob::new(f.env(), Some(client(&m)))
        .run_item(id)
        .await
        .unwrap();
    let r = f.row(id);
    assert_eq!(
        (r.title.as_str(), r.overview.as_deref()),
        ("My Own Title", Some("Mine"))
    );
    assert!(f.store.values(id, "genre").unwrap().is_empty());
    assert_eq!(r.community_rating, Some(8.2)); // unlocked fields still fill
}

#[tokio::test(flavor = "multi_thread")]
async fn meta11_running_twice_changes_nothing() {
    let f = Fix::new();
    let (id, _) = f.add_movie("The Matrix (1999)", "The Matrix", Some(1999), vec![]);
    let m = tmdb_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let before = f.store.all_items();
    let out = job.run_item(id).await.unwrap();
    assert!(
        matches!(&out, Outcome::Updated { fields, .. } if fields.is_empty()),
        "{out:?}"
    );
    let after = f.store.all_items();
    assert_eq!(before.len(), after.len()); // no extra collection or duplicate rows
    assert_eq!(f.store.people(id).unwrap().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn meta10_no_match_is_cached_negatively() {
    let f = Fix::new();
    let (id, _) = f.add_movie("Unknown Film (2020)", "Unknown Film", Some(2020), vec![]);
    let m = Arc::new(MockTransport::new().route("/search/movie", 200, EMPTY));
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    // One search with the year, one without it (a wrong year in a folder name must not hide a match).
    assert_eq!(m.requests().len(), 2);
    let st: MetaState = serde_json::from_value(
        SettingRepo::get(&f.store, &state_key(&id))
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(st.negative && st.not_before_ms > NOW);
    job.run_item(id).await.unwrap();
    assert_eq!(
        m.requests().len(),
        2,
        "second run must not call the provider"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn meta17_rate_limit_backs_off() {
    let f = Fix::new();
    let (id, _) = f.add_movie("Film (2020)", "Film", Some(2020), vec![]);
    let m = Arc::new(MockTransport::new().route_response(
        "/search/movie",
        HttpResponse::new(429, b"{}".to_vec()).with_header("Retry-After", "7200"),
    ));
    let job = MetaJob::new(f.env(), Some(client(&m)));
    let out = job.run_item(id).await.unwrap();
    assert_eq!(out, Outcome::Deferred);
    let st: MetaState = serde_json::from_value(
        SettingRepo::get(&f.store, &state_key(&id))
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(st.failures, 1);
    assert_eq!(st.not_before_ms, NOW + 7_200_000);
    job.run_item(id).await.unwrap();
    assert_eq!(m.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn tier3_frame_grab_stays_when_nothing_else_exists() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Plain (2020)", "Plain", Some(2020), vec![]);
    let grab = dir.join("grab.png");
    fs::write(&grab, png_bytes()).unwrap();
    // what the scanner writes: kind primary, source embedded
    ImageRepo::set(
        &f.store,
        engine_domain::ImageRow {
            id: Id::from_bytes([7; 16]),
            owner: ImageOwner::Item,
            owner_id: id,
            kind: "primary".into(),
            idx: 0,
            source: "embedded".into(),
            path: grab.to_string_lossy().into_owned(),
            width: Some(20),
            height: Some(30),
            blurhash: None,
            dominant_rgb: None,
            tag: "grab".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    MetaJob::<NoNet>::new(f.env(), None)
        .run_item(id)
        .await
        .unwrap();
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].source, "embedded");
    // a local poster replaces it
    fs::write(dir.join("poster.png"), png_bytes()).unwrap();
    MetaJob::<NoNet>::new(f.env(), None)
        .run_item(id)
        .await
        .unwrap();
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    assert_eq!((imgs.len(), imgs[0].source.as_str()), (1, "local"));
    assert!(imgs[0].blurhash.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn episodes_and_seasons_use_the_series_id() {
    let f = Fix::new();
    let (series, _) = {
        let id = f
            .store
            .upsert_batch(vec![ItemUpsert {
                library: f.lib,
                kind: ItemKind::Series,
                parent: None,
                existing: None,
                logical_key: "series:bb".into(),
                content_key: "ck:bb".into(),
                title: "Breaking Bad".into(),
                original_title: None,
                sort_title: "breaking bad".into(),
                year: Some(2008),
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![(Provider::Tmdb, "1396".into())],
                files: vec![],
            }])
            .unwrap()[0];
        (id, ())
    };
    let mk = |kind, parent, key: &str, n: Numbers| ItemUpsert {
        library: f.lib,
        kind,
        parent: Some(ParentRef::Existing(parent)),
        existing: None,
        logical_key: key.into(),
        content_key: format!("ck:{key}"),
        title: key.into(),
        original_title: None,
        sort_title: key.into(),
        year: None,
        premiere_at: None,
        numbers: Some(n),
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    };
    let season = f
        .store
        .upsert_batch(vec![mk(
            ItemKind::Season,
            series,
            "s1",
            Numbers {
                season: Some(1),
                ..Default::default()
            },
        )])
        .unwrap()[0];
    let ep = f
        .store
        .upsert_batch(vec![mk(
            ItemKind::Episode,
            season,
            "e1",
            Numbers {
                season: Some(1),
                episode: Some(1),
                ..Default::default()
            },
        )])
        .unwrap()[0];
    let m = Arc::new(
        MockTransport::new()
            .route("/tv/1396/season/1/episode/1", 200, EP)
            .route("/tv/1396/season/1", 200, SEASON)
            .route("/tv/1396", 200, TV)
            .route_response(
                "/t/p/w185/jk.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            )
            .route_response(
                "/t/p/w780/still1.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            )
            .route_response(
                "/t/p/original/s1.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            ),
    );
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(series).await.unwrap();
    job.run_item(season).await.unwrap();
    job.run_item(ep).await.unwrap();
    let e = f.row(ep);
    assert_eq!(e.overview.as_deref(), Some("Walter White starts cooking."));
    assert_eq!(e.runtime_ms, Some(58 * 60_000));
    assert_eq!(f.row(season).overview.as_deref(), Some("The first season."));
    assert_eq!(f.row(series).official_rating.as_deref(), Some("TV-MA"));
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, ep).unwrap();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].kind, "primary");

    // The cast of the episode comes with the same request, guests apart.
    let cast = |id| {
        let l = f.store.people(id).unwrap();
        l.into_iter().map(|p| (p.name, p.kind)).collect::<Vec<_>>()
    };
    let one = |n: &str, k: &str| (n.to_owned(), k.to_owned());
    let bryan = one("Bryan Cranston", "actor");
    let director = one("Vince Gilligan", "director");
    let guest = one("John Koyama", "guest");
    assert_eq!(cast(ep), [director, bryan.clone(), guest]);
    assert_eq!(cast(season), [bryan]);
    let asked = |part: &str| {
        m.requests()
            .iter()
            .filter(|r| r.url.path().contains(part))
            .count()
    };
    assert_eq!(asked("/episode/1"), 1);
    // The person page of a guest leads to the series.
    let people = f.store.people(ep).unwrap();
    let john = people.iter().find(|p| p.kind == "guest").unwrap().person_id;
    assert_eq!(f.store.person_items(john).unwrap(), [series]);
    // Portraits wait until the scan is through.
    let portrait = || {
        ImageRepo::list(&f.store, ImageOwner::Person, john)
            .unwrap()
            .len()
    };
    assert_eq!((asked("/jk.jpg"), portrait()), (0, 0));
    while job.fetch_portraits(1).await.unwrap() {}
    assert_eq!((asked("/jk.jpg"), portrait()), (1, 1));
}

#[test]
fn an_nfo_tells_guests_from_the_cast() {
    let x = "<episodedetails><title>E</title><actor><name>A</name><role>R</role></actor>\
             <actor><name>G</name><type>GuestStar</type></actor></episodedetails>";
    let p = crate::nfo::parse(x.as_bytes()).unwrap().to_patch();
    let kinds: Vec<_> = p
        .people
        .unwrap()
        .into_iter()
        .map(|c| (c.name, c.kind))
        .collect();
    let one = |n: &str, k: &str| (n.to_owned(), k.to_owned());
    assert_eq!(kinds, [one("A", "actor"), one("G", "guest")]);
}

// ---- IMG-01: local discovery

#[test]
fn img01_local_images_by_jellyfin_naming() {
    let names = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let dir = Path::new("/lib/Film");
    let all = names(&[
        "Film.mkv",
        "folder.jpg",
        "poster.png",
        "backdrop.jpg",
        "backdrop2.jpg",
        "fanart.jpg",
        "landscape.jpg",
        "logo.png",
        "banner.jpg",
        "disc.png",
        "art.svg",
        "evil.svg",
        "._poster.jpg",
        "notes.txt",
        "clearlogo.avif",
    ]);
    let got = pick_images(dir, &all, Some("Film"), Scope::Movie);
    let kinds: Vec<(&str, u32, String)> = got
        .iter()
        .map(|i| {
            (
                i.kind,
                i.idx,
                i.path.file_name().unwrap().to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert!(
        kinds.contains(&("primary", 0, "poster.png".into())),
        "{kinds:?}"
    );
    let backs: Vec<_> = kinds.iter().filter(|k| k.0 == "backdrop").collect();
    assert_eq!(backs.len(), 3, "{kinds:?}");
    for k in ["thumb", "logo", "banner", "disc"] {
        assert!(kinds.iter().any(|x| x.0 == k), "{k}");
    }
    assert!(
        kinds
            .iter()
            .all(|k| !k.2.ends_with(".svg") && !k.2.starts_with('.') && !k.2.ends_with(".avif"))
    );
    // stem-based names
    let got = pick_images(
        dir,
        &names(&["Film-poster.jpg", "Film-fanart.jpg", "Film.jpg"]),
        Some("Film"),
        Scope::Movie,
    );
    assert!(got.iter().any(|i| i.kind == "primary") && got.iter().any(|i| i.kind == "backdrop"));
    // an episode takes only its own names
    let got = pick_images(
        dir,
        &names(&["poster.jpg", "S01E01.jpg", "S01E02-thumb.jpg"]),
        Some("S01E01"),
        Scope::Episode,
    );
    assert_eq!(got.len(), 1);
    assert!(got[0].path.ends_with("S01E01.jpg"));
}

// ---- audit round

#[tokio::test]
async fn sec31_redirect_to_a_foreign_host_is_refused() {
    let m = Arc::new(MockTransport::new().route_response(
        "/movie/603",
        HttpResponse {
            status: 200,
            headers: vec![],
            body: MOVIE.as_bytes().to_vec(),
            url: Some(swiftly_net::Url::parse("https://169.254.169.254/latest/meta-data").unwrap()),
        },
    ));
    let c = client(&m);
    assert_eq!(
        c.details(Kind::Movie, 603).await.map(|_| ()),
        Err(TmdbError::HostNotAllowed)
    );
    let m = Arc::new(MockTransport::new().route_response(
        "/t/p/w185/a.jpg",
        HttpResponse {
            status: 200,
            headers: vec![],
            body: png_bytes(),
            url: Some(swiftly_net::Url::parse("https://evil.example/a.jpg").unwrap()),
        },
    ));
    assert_eq!(
        client(&m).download_image("w185", "/a.jpg").await,
        Err(TmdbError::HostNotAllowed)
    );
}

#[test]
fn sec73_provider_text_is_cut_in_one_place() {
    let mut p = MetaPatch {
        overview: Some("x".repeat(10 * 1024 * 1024)),
        title: Some("t\u{0}".repeat(1000)),
        genres: Some(vec!["g".repeat(5000); 3000]),
        people: Some(vec![
            engine_domain::PersonCredit {
                name: "n".repeat(9000),
                kind: "actor".into(),
                role: Some("r".repeat(9000)),
                tmdb_id: None,
                profile: None
            };
            2000
        ]),
        ..Default::default()
    };
    crate::sanitize::sanitize(&mut p);
    assert_eq!(p.overview.as_ref().unwrap().chars().count(), 10_000);
    assert!(p.title.as_ref().unwrap().chars().count() <= 512 && !p.title.unwrap().contains('\0'));
    assert!(
        p.genres.as_ref().unwrap().len() <= 500
            && p.genres.unwrap().iter().all(|g| g.chars().count() <= 512)
    );
    let people = p.people.unwrap();
    assert!(
        people.len() <= 500
            && people[0].name.chars().count() == 512
            && people[0].role.as_ref().unwrap().chars().count() == 512
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sec73_a_huge_overview_is_stored_cut() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "Big [tmdbid-77]",
        "Big",
        None,
        vec![(Provider::Tmdb, "77".into())],
    );
    let big = format!(
        "{{\"id\":77,\"title\":\"Big\",\"overview\":\"{}\"}}",
        "y".repeat(6 * 1024 * 1024)
    );
    let m = Arc::new(MockTransport::new().route("/movie/77", 200, &big));
    MetaJob::new(f.env(), Some(client(&m)))
        .run_item(id)
        .await
        .unwrap();
    assert_eq!(f.row(id).overview.unwrap().chars().count(), 10_000);
}

#[tokio::test]
async fn an_image_answer_must_say_it_is_an_image() {
    let m = Arc::new(
        MockTransport::new()
            .route_response("/t/p/w185/a.jpg", HttpResponse::new(200, png_bytes()))
            .route_response(
                "/t/p/w185/b.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "text/html"),
            )
            .route_response(
                "/t/p/w185/c.jpg",
                HttpResponse::new(200, png_bytes())
                    .with_header("Content-Type", "image/jpeg; charset=binary"),
            ),
    );
    assert_eq!(
        client(&m).download_image("w185", "/a.jpg").await,
        Err(TmdbError::Parse)
    );
    assert_eq!(
        client(&m).download_image("w185", "/b.jpg").await,
        Err(TmdbError::Parse)
    );
    assert!(client(&m).download_image("w185", "/c.jpg").await.is_ok());
}

// ---- real NAS layouts: series art, season posters, episode titles, descriptions, starvation

impl Fix {
    fn item(
        &self,
        kind: ItemKind,
        parent: Option<Id>,
        key: &str,
        title: &str,
        n: Option<Numbers>,
        file: Option<(&Path, &str)>,
    ) -> Id {
        let files = file
            .map(|(dir, name)| {
                DirRepo::upsert(
                    &self.store,
                    &DirRef {
                        library: self.lib,
                        abs_path: dir.to_path_buf(),
                    },
                    None,
                    1,
                    1,
                    0,
                    1,
                )
                .unwrap();
                vec![FileUpsert {
                    dir: DirRef {
                        library: self.lib,
                        abs_path: dir.to_path_buf(),
                    },
                    name: name.to_owned(),
                    size: 1,
                    mtime_ns: 1,
                    created_ms: None,
                    inode: None,
                    kind: FileKind::Video,
                    part_no: None,
                    version_label: None,
                    probe_tier: 0,
                    media: None,
                    existing_file: None,
                }]
            })
            .unwrap_or_default();
        self.store
            .upsert_batch(vec![ItemUpsert {
                library: self.lib,
                kind,
                parent: parent.map(ParentRef::Existing),
                existing: None,
                logical_key: key.into(),
                content_key: format!("ck:{key}"),
                title: title.into(),
                original_title: None,
                sort_title: title.to_lowercase(),
                year: None,
                premiere_at: None,
                numbers: n,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files,
            }])
            .unwrap()[0]
    }

    /// One series with season 2 and one episode; `nested` puts the episode in `Season 02/`.
    fn show(&self, nested: bool) -> (Id, Id, Id, PathBuf) {
        let root = self.movie_dir(if nested {
            "Adults (2025)"
        } else {
            "Adults flat"
        });
        let ep_dir = if nested {
            let d = root.join("Season 02");
            fs::create_dir_all(&d).unwrap();
            d
        } else {
            root.clone()
        };
        let series = self.item(
            ItemKind::Series,
            None,
            &format!("s{nested}"),
            "Adults",
            None,
            None,
        );
        let sn = Numbers {
            season: Some(2),
            ..Default::default()
        };
        let season = self.item(
            ItemKind::Season,
            Some(series),
            &format!("se{nested}"),
            "Season 2",
            Some(sn),
            None,
        );
        let ep = Numbers {
            season: Some(2),
            episode: Some(7),
            ..Default::default()
        };
        let file = "Adults - S02E07 - C Alert [WEBDL-1080p]-TSCC.mkv";
        fs::write(ep_dir.join(file), b"x").unwrap();
        let episode = self.item(
            ItemKind::Episode,
            Some(season),
            &format!("e{nested}"),
            "C Alert",
            Some(ep),
            Some((&ep_dir, file)),
        );
        (series, season, episode, root)
    }
}

fn tiny(dir: &Path, name: &str) {
    fs::write(dir.join(name), png_bytes()).unwrap();
}

async fn run_all(f: &Fix, ids: &[Id]) {
    let job = MetaJob::<NoNet>::new(f.env(), None);
    for id in ids {
        job.run_item(*id).await.unwrap();
    }
}

fn primary_name(f: &Fix, id: Id) -> Option<String> {
    ImageRepo::list(&f.store, ImageOwner::Item, id)
        .unwrap()
        .into_iter()
        .find(|i| i.kind == "primary")
        .map(|i| {
            Path::new(&i.path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
}

#[tokio::test(flavor = "multi_thread")]
async fn nas01_series_and_season_art_from_the_folders() {
    for nested in [true, false] {
        let f = Fix::new();
        let (series, season, episode, root) = f.show(nested);
        let ep_dir = if nested {
            root.join("Season 02")
        } else {
            root.clone()
        };
        for n in [
            "folder.jpg",
            "backdrop.jpg",
            "landscape.jpg",
            "logo.png",
            "season02-poster.jpg",
            "season01-poster.jpg",
        ] {
            tiny(&root, n);
        }
        tiny(
            &ep_dir,
            "Adults - S02E07 - C Alert [WEBDL-1080p]-TSCC-thumb.jpg",
        );
        run_all(&f, &[series, season, episode]).await;
        let kinds = |id| {
            let mut k: Vec<String> = ImageRepo::list(&f.store, ImageOwner::Item, id)
                .unwrap()
                .into_iter()
                .map(|i| i.kind)
                .collect();
            k.sort();
            k
        };
        assert_eq!(
            kinds(series),
            ["backdrop", "logo", "primary", "thumb"],
            "nested={nested}"
        );
        assert_eq!(primary_name(&f, series).as_deref(), Some("folder.jpg"));
        // the season poster is the season's own file, never the series' folder.jpg
        assert_eq!(
            primary_name(&f, season).as_deref(),
            Some("season02-poster.jpg"),
            "nested={nested}"
        );
        assert!(primary_name(&f, episode).unwrap().ends_with("-thumb.jpg"));
    }
}

/// An album in disc folders keeps its cover beside them, seldom in one of them; the picture of the
/// artist lies one folder further up than usual.
#[tokio::test(flavor = "multi_thread")]
async fn an_album_in_disc_folders_has_the_cover_beside_them() {
    for (place, name) in [("", "cover.jpg"), ("CD1", "folder.jpg")] {
        let f = Fix::new();
        let band = f.movie_dir("Band");
        let album_dir = band.join("Live (2001)");
        let disc = album_dir.join("CD1");
        fs::create_dir_all(&disc).unwrap();
        fs::write(disc.join("01.flac"), b"x").unwrap();
        tiny(&album_dir.join(place), name);
        tiny(&band, "poster.jpg");
        let artist = f.item(ItemKind::Artist, None, "a", "Band", None, None);
        let album = f.item(ItemKind::Album, Some(artist), "b", "Live", None, None);
        let song = Some((disc.as_path(), "01.flac"));
        f.item(ItemKind::Track, Some(album), "c", "One", None, song);
        run_all(&f, &[artist, album]).await;
        assert_eq!(primary_name(&f, album).as_deref(), Some(name), "{place}");
        assert_eq!(primary_name(&f, artist).as_deref(), Some("poster.jpg"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nas02_season_folder_art_and_a_season_without_art() {
    let f = Fix::new();
    let (series, season, episode, root) = f.show(true);
    tiny(&root, "folder.jpg");
    tiny(&root.join("Season 02"), "poster.jpg");
    run_all(&f, &[series, season, episode]).await;
    assert_eq!(primary_name(&f, season).as_deref(), Some("poster.jpg"));
    // flat layout: the series' folder.jpg is not the season's poster
    let g = Fix::new();
    let (series, season, episode, root) = g.show(false);
    tiny(&root, "folder.jpg");
    run_all(&g, &[series, season, episode]).await;
    assert_eq!(primary_name(&g, series).as_deref(), Some("folder.jpg"));
    assert_eq!(primary_name(&g, season), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn nas03_nfo_titles_and_descriptions_for_every_level() {
    let f = Fix::new();
    let (series, season, episode, root) = f.show(true);
    fs::write(root.join("tvshow.nfo"), "<tvshow><title>Adults</title><outline>Short.</outline><genre>Comedy</genre><year>2025</year></tvshow>").unwrap();
    fs::write(
        root.join("Season 02/season.nfo"),
        "<season><plot>The second season.</plot></season>",
    )
    .unwrap();
    fs::write(
        root.join("Season 02/Adults - S02E07 - C Alert [WEBDL-1080p]-TSCC.nfo"),
        "<episodedetails><title>C-Alert</title><plot>Ep plot.</plot><runtime>25</runtime></episodedetails>",
    )
    .unwrap();
    run_all(&f, &[series, season, episode]).await;
    assert_eq!(f.row(series).overview.as_deref(), Some("Short.")); // outline when there is no plot
    assert_eq!(f.store.values(series, "genre").unwrap(), ["Comedy"]);
    assert_eq!(
        f.row(season).overview.as_deref(),
        Some("The second season.")
    );
    let e = f.row(episode);
    assert_eq!(e.title, "C-Alert");
    assert_eq!(e.overview.as_deref(), Some("Ep plot."));
    assert_eq!(e.runtime_ms, Some(25 * 60_000));
}

#[test]
fn nas04_tracks_never_starve_the_pending_list() {
    let f = Fix::new();
    for i in 0..40 {
        f.item(
            ItemKind::Track,
            None,
            &format!("t{i}"),
            &format!("Track {i}"),
            None,
            None,
        );
    }
    let (series, _, _, _) = f.show(true);
    let got = MetaRepo::pending_meta(&f.store, &["series", "season", "episode"], NOW, 2).unwrap();
    assert!(got.contains(&series), "{got:?}");
}

/// The first run over a big library is on its way: a film and an episode that arrive now are next,
/// not last. A series that was never filled stands before its own season and episode.
#[test]
fn a_title_that_just_arrived_does_not_wait_behind_the_first_run() {
    let f = Fix::new();
    let kinds = ["movie", "series", "season", "episode"];
    let movie = |n: &str| f.item(ItemKind::Movie, None, n, n, None, None);
    let next = |limit| MetaRepo::pending_meta(&f.store, &kinds, NOW, limit).unwrap();
    let (series, season, _, _) = f.show(true);
    let filled = |id| MetaRepo::apply_meta(&f.store, id, MetaPatch::default(), NOW).unwrap();
    for id in next(10) {
        filled(id);
    }
    let old: Vec<Id> = (0..60).map(|i| movie(&format!("old{i}"))).collect();
    let film = movie("new");
    assert_eq!(next(50)[0], film);
    let numbers = Numbers {
        season: Some(2),
        episode: Some(8),
        ..Default::default()
    };
    let episode = f.item(
        ItemKind::Episode,
        Some(season),
        "e8",
        "Episode 8",
        Some(numbers),
        None,
    );
    assert_eq!(next(50)[..2], [episode, film]);

    let (s2, n2, e2, _) = f.show(false);
    assert_eq!(next(50)[..5], [s2, n2, e2, episode, film]);
    assert_eq!(next(2), [s2, n2]);
    for id in [s2, n2, e2, episode, film] {
        filled(id);
    }
    let left = next(1000);
    assert_eq!(left.len(), old.len());
    assert!(left.iter().all(|i| old.contains(i)));
    // Filled long ago: only after everything that has nothing yet, the longest ago first.
    let again = MetaRepo::pending_meta(&f.store, &kinds, i64::MAX, 1000).unwrap();
    assert_eq!(again[60], series);
    assert_eq!(again.len(), 68);
    let distinct: std::collections::HashSet<Id> = again.iter().copied().collect();
    assert_eq!(distinct.len(), again.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn series_art_is_never_read_from_above_the_library_root() {
    let f = Fix::new();
    // The episodes sit in a season folder that IS the library root; its parent is outside.
    let root = fs::canonicalize(f.dir.path().join("movies")).unwrap();
    let outside = root.parent().unwrap().to_path_buf();
    tiny(&outside, "folder.jpg");
    tiny(&outside, "season02-poster.jpg");
    let series = f.item(ItemKind::Series, None, "sx", "Adults", None, None);
    let sn = Numbers {
        season: Some(2),
        ..Default::default()
    };
    let season = f.item(
        ItemKind::Season,
        Some(series),
        "sex",
        "Season 2",
        Some(sn),
        None,
    );
    let ep = Numbers {
        season: Some(2),
        episode: Some(1),
        ..Default::default()
    };
    fs::write(root.join("Adults - S02E01.mkv"), b"x").unwrap();
    f.item(
        ItemKind::Episode,
        Some(season),
        "ex",
        "One",
        Some(ep),
        Some((&root, "Adults - S02E01.mkv")),
    );
    run_all(&f, &[series, season]).await;
    for id in [series, season] {
        assert!(
            ImageRepo::list(&f.store, ImageOwner::Item, id)
                .unwrap()
                .is_empty(),
            "images from outside the library root were used"
        );
    }
}

// ---- localized text falls back to English; folder names with a subtitle still find the series

fn german_client(m: &Arc<MockTransport>) -> TmdbClient<Shared> {
    TmdbClient::with_rate(
        Shared(Arc::clone(m)),
        Secret::new("eyJsecret.key.123"),
        "de-DE",
        "DE",
        1000,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_german_text_falls_back_to_english_once() {
    let de = r#"{"id":62085,"name":"","overview":"","air_date":"2008-01-20"}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/tv/1396/season/1/episode/1", 200, de)
            .route("/tv/1396/season/1/episode/1", 200, EP),
    );
    let c = german_client(&m);
    let d = c.episode(1396, 1, 1).await.unwrap();
    assert_eq!(d.patch.title.as_deref(), Some("Pilot"));
    assert_eq!(
        d.patch.overview.as_deref(),
        Some("Walter White starts cooking.")
    );
    let reqs = seen(&m);
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0].contains("language=de-DE") && reqs[1].contains("language=en-US"));
    // A localized answer needs no second call.
    let m2 = Arc::new(MockTransport::new().route("/tv/1396/season/1/episode/1", 200, EP));
    german_client(&m2).episode(1396, 1, 1).await.unwrap();
    assert_eq!(m2.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn subtitle_folder_name_is_found_by_its_head_part() {
    let hit = r#"{"results":[{"id":1399,"name":"Game of Thrones","original_name":"Game of Thrones","first_air_date":"2011-04-17","popularity":500.0}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/search/tv", 200, EMPTY) // full name with year
            .route("/search/tv", 200, EMPTY) // full name without year
            .route("/search/tv", 200, hit), // head part with year
    );
    let c = german_client(&m);
    let id = crate::job::find_id(
        &c,
        Kind::Tv,
        "Game of Thrones - Das Lied von Eis und Feuer",
        Some(2011),
    )
    .await
    .unwrap();
    assert_eq!(id, Some(1399));
    let reqs = seen(&m);
    assert_eq!(reqs.len(), 3);
    assert!(reqs[2].contains("Game+of+Thrones") && reqs[2].contains("first_air_date_year=2011"));
    assert!(!reqs[2].contains("Eis"));
}

#[test]
fn query_variants_split_at_dash() {
    use crate::matcher::query_variants;
    assert_eq!(query_variants("Dune"), vec!["Dune"]);
    assert_eq!(
        query_variants("Game of Thrones - Das Lied"),
        vec!["Game of Thrones - Das Lied", "Game of Thrones"]
    );
}

#[test]
fn placeholder_titles_are_recognised() {
    use crate::tmdb::is_placeholder_title as p;
    assert!(p("Folge 3", 3) && p("Episode 3", 3) && p("Épisode 12", 12) && p(" Aflevering 1 ", 1));
    assert!(!p("Folge 3", 4) && !p("Pilot", 1) && !p("Staffel 1", 2));
    assert!(
        !p("Room 101 Dalmatians 3", 3),
        "more than one word before the number"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn german_placeholder_episode_title_takes_the_english_one() {
    let de = r#"{"id":1,"name":"Folge 1","overview":"Handlung","air_date":"2026-01-01"}"#;
    let en = r#"{"id":1,"name":"The Scrub","overview":"Plot","air_date":"2026-01-01"}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/tv/9/season/2/episode/1", 200, de)
            .route("/tv/9/season/2/episode/1", 200, en),
    );
    let d = german_client(&m).episode(9, 2, 1).await.unwrap();
    assert_eq!(d.patch.title.as_deref(), Some("The Scrub"));
    assert_eq!(d.patch.overview.as_deref(), Some("Handlung"));
    // Both languages only say "Episode 1": no title at all, the file's own stays.
    let en2 = r#"{"id":1,"name":"Episode 1","overview":"","air_date":"2026-01-01"}"#;
    let m2 = Arc::new(
        MockTransport::new()
            .route("/tv/9/season/2/episode/1", 200, de)
            .route("/tv/9/season/2/episode/1", 200, en2),
    );
    let d2 = german_client(&m2).episode(9, 2, 1).await.unwrap();
    assert_eq!(d2.patch.title, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn english_folder_name_of_a_german_show_is_found_by_the_english_search() {
    let hit_en = r#"{"results":[{"id":117057,"name":"Who Steals My Show!","original_name":"Wer stiehlt mir die Show?","first_air_date":"2021-03-06","popularity":5.0}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/search/tv", 200, EMPTY)
            .route("/search/tv", 200, EMPTY)
            .route("/search/tv", 200, hit_en),
    );
    let id = crate::job::find_id(
        &german_client(&m),
        Kind::Tv,
        "Who Steals My Show!",
        Some(2021),
    )
    .await
    .unwrap();
    assert_eq!(id, Some(117057));
    let reqs = seen(&m);
    assert!(reqs[0].contains("language=de-DE") && reqs[2].contains("language=en-US"));
}

#[tokio::test(flavor = "multi_thread")]
async fn alias_of_a_hit_of_the_year_finds_the_show() {
    let other = r#"{"results":[{"id":70252,"name":"Das Duell um die Geld","original_name":"Das Duell um die Geld","first_air_date":"2016-03-01","popularity":3.0}]}"#;
    let alts = r#"{"id":70252,"results":[{"iso_3166_1":"US","title":"The Battle for the Money","type":""}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/search/tv", 200, other)
            .route("/search/tv", 200, EMPTY)
            .route("/search/tv", 200, other)
            .route("/search/tv", 200, EMPTY)
            .route("/tv/70252/alternative_titles", 200, alts),
    );
    let id = crate::job::find_id(
        &german_client(&m),
        Kind::Tv,
        "The Battle for the Money",
        Some(2016),
    )
    .await
    .unwrap();
    assert_eq!(id, Some(70252));
    let searches = seen(&m).iter().filter(|u| u.contains("/search/tv")).count();
    assert_eq!(searches, 4, "the alias step reuses the first search");
}

/// The old film stands on TMDB under a long German title, the new one under the exact name: the
/// folder's year decides, not the name alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_film_of_another_year_never_wins_over_one_of_the_folders_year() {
    let old_de = r#"{"results":[{"id":653,"title":"Nosferatu \u2013 Eine Symphonie des Grauens","original_title":"Nosferatu, eine Symphonie des Grauens","release_date":"1922-02-16","popularity":9.0}]}"#;
    let new_de = r#"{"results":[{"id":426063,"title":"Nosferatu - Der Untote","original_title":"Nosferatu","release_date":"2024-12-25","popularity":90.0}]}"#;
    let old_en = r#"{"results":[{"id":653,"title":"Nosferatu","original_title":"Nosferatu, eine Symphonie des Grauens","release_date":"1922-02-16","popularity":9.0}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/search/movie", 200, old_de) // de, with year
            .route("/search/movie", 200, new_de) // de, no year
            .route("/search/movie", 200, old_en), // en, with year
    );
    let id = crate::job::find_id(&german_client(&m), Kind::Movie, "Nosferatu", Some(1922))
        .await
        .unwrap();
    assert_eq!(id, Some(653));
    assert_eq!(m.requests().len(), 3);
}

/// A wrong year in the folder name still finds the film when nothing of that year has its name.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_year_in_the_folder_name_still_finds_the_film() {
    let hit = r#"{"results":[{"id":11,"title":"Dune","original_title":"Dune","release_date":"2021-09-15","popularity":90.0}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/search/movie", 200, EMPTY)
            .route("/search/movie", 200, hit)
            .route("/search/movie", 200, EMPTY)
            .route("/search/movie", 200, hit),
    );
    let id = crate::job::find_id(&german_client(&m), Kind::Movie, "Dune", Some(2012))
        .await
        .unwrap();
    assert_eq!(id, Some(11));
}

#[test]
fn an_empty_title_key_never_equals_another() {
    use crate::matcher::same_title;
    assert!(!same_title("!!!", "???"));
    assert!(!same_title("", ""));
    assert!(same_title("Spider-Man", "spider man"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unusable_title_is_never_sent_to_the_provider() {
    let m = Arc::new(MockTransport::new());
    let id = crate::job::find_id(&german_client(&m), Kind::Tv, "mkv", Some(2000))
        .await
        .unwrap();
    assert_eq!(id, None);
    assert!(seen(&m).is_empty());
}

#[test]
fn a_no_match_from_older_rules_does_not_block() {
    use crate::backoff::{MATCH_RULES, MetaState};
    let now = 1_000;
    assert!(MetaState::after_no_match(now).blocked(now + 1));
    // The state as an older engine stored it (no `rules` field).
    let old: MetaState =
        serde_json::from_str(r#"{"failures":0,"negative":true,"not_before_ms":99999999999}"#)
            .unwrap();
    assert_ne!(old.rules, MATCH_RULES);
    assert!(!old.blocked(now));
    assert!(
        MetaState::default()
            .after_failure(now, None)
            .blocked(now + 1)
    );
}

// ---- German TV shows (fix-dtv): the three folders of the Jellyfin comparison

const TVMAZE_WHO: &str = r#"[{"score":0.51,"show":{"id":41234,"name":"Wer stiehlt mir die Show?","premiered":"2021-01-05","externals":{"tvrage":null,"thetvdb":390143,"imdb":"tt13648914"}}}]"#;
const TVMAZE_BATTLE: &str = r#"[{"score":0.9,"show":{"id":79813,"name":"Das Duell um die Geld","premiered":"2016-02-01","externals":{"thetvdb":311581,"imdb":"tt6221654"}}}]"#;
const FIND_WHO: &str =
    r#"{"movie_results":[],"tv_results":[{"id":117057,"name":"Wer stiehlt mir die Show?"}]}"#;
const FIND_BATTLE: &str =
    r#"{"movie_results":[],"tv_results":[{"id":70252,"name":"Das Duell um die Geld"}]}"#;

/// "Who Steals My Show!" is on TMDB only under its German name; TVmaze lists the English name as an
/// alias and names the TheTVDB id, which TMDB resolves (what Jellyfin's TVDB provider does).
#[tokio::test(flavor = "multi_thread")]
async fn golden_who_steals_my_show_is_found_through_the_tvmaze_alias() {
    let m = Arc::new(
        MockTransport::new()
            .route("/search/tv", 200, EMPTY) // de, with year
            .route("/search/tv", 200, EMPTY) // de, no year
            .route("/search/tv", 200, EMPTY) // en, with year
            .route("/search/tv", 200, EMPTY) // en, no year
            .route("/search/shows", 200, TVMAZE_WHO)
            .route(
                "/shows/41234/akas",
                200,
                r#"[{"name":"Who Steals My Show?","country":null}]"#,
            )
            .route("/find/390143", 200, FIND_WHO),
    );
    let c = german_client(&m);
    let id = crate::job::find_id(&c, Kind::Tv, "Who Steals My Show!", Some(2021))
        .await
        .unwrap();
    assert_eq!(id, Some(117057));
    let reqs = seen(&m);
    assert!(reqs.iter().any(|r| r.contains("external_source=tvdb_id")));
    // The TMDB key never goes to TVmaze.
    for r in reqs.iter().filter(|r| r.contains("api.tvmaze.com")) {
        assert!(
            !r.contains("eyJsecret.key.123") && !r.contains("api_key"),
            "{r}"
        );
    }
}

/// "TV Total" needs no bridge: TMDB's own search finds it, title as Jellyfin shows it.
#[tokio::test(flavor = "multi_thread")]
async fn golden_tv_total_is_found_by_the_tmdb_search() {
    let hit = r#"{"results":[{"id":67151,"name":"TV total Wok-WM","original_name":"TV total Wok-WM","first_air_date":"2003-11-06","popularity":4.8},{"id":14614,"name":"TV total","original_name":"TV total","first_air_date":"1999-03-08","popularity":6.5}]}"#;
    let m = Arc::new(MockTransport::new().route("/search/tv", 200, hit));
    let id = crate::job::find_id(&german_client(&m), Kind::Tv, "TV Total", Some(1999))
        .await
        .unwrap();
    assert_eq!(id, Some(14614));
    assert_eq!(m.requests().len(), 1);
}

/// "The Battle for the Money": the English name is on TMDB nowhere and TVmaze has no alias for it
/// today, so without a name source it stays unmatched (needs TheTVDB, see ROADMAP). When TVmaze
/// lists the alias the same path resolves it to 70252.
#[tokio::test(flavor = "multi_thread")]
async fn golden_battle_for_the_money_needs_a_name_source() {
    let none = |extra: &'static str| {
        Arc::new(
            MockTransport::new()
                .route("/search/tv", 200, EMPTY)
                .route("/search/tv", 200, EMPTY)
                .route("/search/tv", 200, EMPTY)
                .route("/search/tv", 200, EMPTY)
                .route("/search/shows", 200, TVMAZE_BATTLE)
                .route("/shows/79813/akas", 200, extra)
                .route("/find/311581", 200, FIND_BATTLE),
        )
    };
    let m = none("[]");
    let id = crate::job::find_id(
        &german_client(&m),
        Kind::Tv,
        "The Battle for the Money",
        Some(2016),
    )
    .await
    .unwrap();
    assert_eq!(id, None, "no source names the show in English");
    let m = none(r#"[{"name":"The Battle for the Money","country":null}]"#);
    let id = crate::job::find_id(
        &german_client(&m),
        Kind::Tv,
        "The Battle for the Money",
        Some(2016),
    )
    .await
    .unwrap();
    assert_eq!(id, Some(70252));
}

#[test]
fn tvmaze_pick_needs_an_exact_name_and_a_near_year() {
    use crate::matcher::pick_tvmaze;
    use crate::tmdb::TvmazeShow;
    let s = |n: &str, y| TvmazeShow {
        names: vec![n.into()],
        year: y,
        tvdb: Some(1),
        imdb: None,
    };
    let shows = [s("Who Steals My Show?", Some(2021))];
    assert!(pick_tvmaze(&shows, "Who Steals My Show!", Some(2021)).is_some());
    assert!(pick_tvmaze(&shows, "Who Steals My Show!", None).is_some());
    assert!(pick_tvmaze(&shows, "Who Steals My Show!", Some(2010)).is_none());
    assert!(pick_tvmaze(&shows, "Who Steals", Some(2021)).is_none());
}

#[test]
fn image_language_order_depends_on_the_kind() {
    use crate::tmdb::{ImageKind as K, best_image, image_language_rank as r};
    // posters and logos: library language > en > no language > rest
    for k in [K::Poster, K::Logo] {
        assert!(r(k, Some("de"), "de") > r(k, Some("en"), "de"));
        assert!(r(k, Some("en"), "de") > r(k, None, "de"));
        assert!(r(k, None, "de") > r(k, Some("fr"), "de"));
        assert_eq!(r(k, Some(""), "de"), r(k, None, "de"));
    }
    // backdrops and stills: no language > library language > en > rest
    for k in [K::Backdrop, K::Still] {
        assert!(r(k, None, "de") > r(k, Some("de"), "de"));
        assert!(r(k, Some("de"), "de") > r(k, Some("en"), "de"));
        assert!(r(k, Some("en"), "de") > r(k, Some("fr"), "de"));
    }
    // the library language is English: it is the library language first
    assert!(r(K::Poster, Some("en"), "en") > r(K::Poster, None, "en"));
    let list = serde_json::json!([
        {"file_path":"/fr.jpg","iso_639_1":"fr","vote_average":9.0,"vote_count":50},
        {"file_path":"/en.jpg","iso_639_1":"en","vote_average":8.0,"vote_count":50},
        {"file_path":"/none.jpg","iso_639_1":null,"vote_average":5.0,"vote_count":5},
        {"file_path":"/de-low.jpg","iso_639_1":"de","vote_average":1.0,"vote_count":1},
        {"file_path":"/de-top.jpg","iso_639_1":"de","vote_average":6.0,"vote_count":3}
    ]);
    assert_eq!(
        best_image(&list, "de", K::Poster).as_deref(),
        Some("/de-top.jpg")
    );
    assert_eq!(
        best_image(&list, "de", K::Backdrop).as_deref(),
        Some("/none.jpg")
    );
    // No German art: English beats the text-free image on a poster, not on a backdrop.
    let list = serde_json::json!([list[0], list[1], list[2]]);
    assert_eq!(
        best_image(&list, "de", K::Poster).as_deref(),
        Some("/en.jpg")
    );
    assert_eq!(best_image(&list, "de", K::Logo).as_deref(), Some("/en.jpg"));
    assert_eq!(
        best_image(&list, "de", K::Still).as_deref(),
        Some("/none.jpg")
    );
    let list = serde_json::json!([list[0], list[2]]);
    assert_eq!(
        best_image(&list, "de", K::Poster).as_deref(),
        Some("/none.jpg")
    );
    assert_eq!(best_image(&serde_json::json!([]), "de", K::Poster), None);
}

#[test]
fn votes_then_pixels_break_a_tie_in_the_same_language() {
    use crate::tmdb::{ImageKind as K, best_image};
    let list = serde_json::json!([
        {"file_path":"/small.jpg","iso_639_1":"en","vote_average":5.0,"vote_count":3,"width":1000,"height":1500},
        {"file_path":"/more-votes.jpg","iso_639_1":"en","vote_average":5.0,"vote_count":9,"width":1000,"height":1500},
        {"file_path":"/big.jpg","iso_639_1":"en","vote_average":5.0,"vote_count":9,"width":2000,"height":3000}
    ]);
    assert_eq!(
        best_image(&list, "en", K::Poster).as_deref(),
        Some("/big.jpg")
    );
}

#[test]
fn a_tiny_image_loses_to_a_big_one_of_the_same_or_next_lower_rank() {
    use crate::tmdb::{ImageKind as K, best_image};
    // Poster, library language de: a tiny German poster loses to a big English one (next lower)...
    let list = serde_json::json!([
        {"file_path":"/de-tiny.jpg","iso_639_1":"de","vote_average":9.0,"vote_count":99,"width":500,"height":750},
        {"file_path":"/en-big.jpg","iso_639_1":"en","vote_average":1.0,"vote_count":1,"width":1000,"height":1500}
    ]);
    assert_eq!(
        best_image(&list, "de", K::Poster).as_deref(),
        Some("/en-big.jpg")
    );
    // ...but not to one two ranks lower; then the tiny one is the best there is.
    let list = serde_json::json!([list[0], {"file_path":"/fr-big.jpg","iso_639_1":"fr","vote_average":9.0,"vote_count":9,"width":2000,"height":3000}]);
    assert_eq!(
        best_image(&list, "de", K::Poster).as_deref(),
        Some("/de-tiny.jpg")
    );
    // Backdrops: 720 px is the line.
    let list = serde_json::json!([
        {"file_path":"/none-small.jpg","iso_639_1":null,"vote_average":9.0,"vote_count":9,"width":960,"height":540},
        {"file_path":"/de-hd.jpg","iso_639_1":"de","vote_average":1.0,"vote_count":1,"width":1920,"height":1080}
    ]);
    assert_eq!(
        best_image(&list, "de", K::Backdrop).as_deref(),
        Some("/de-hd.jpg")
    );
}

/// TMDB 1489932: a text-free tagged fan upload with no votes and 600 px must not
/// beat the voted English poster.
#[test]
fn a_fan_upload_without_votes_does_not_beat_the_voted_poster() {
    use crate::tmdb::{ImageKind as K, best_image};
    let list = serde_json::json!([
        {"file_path":"/pOZnrUX1UMblLiqq9ZtZUde3cQV.jpg","iso_639_1":"en","vote_average":0.0,"vote_count":0,"width":1379,"height":2068},
        {"file_path":"/qnQLoxBy0hRPqrWfXjgcdovKFmV.jpg","iso_639_1":null,"vote_average":0.0,"vote_count":0,"width":600,"height":901},
        {"file_path":"/1iEBScwr7ZWYo51ZXC27heV9pHk.jpg","iso_639_1":"en","vote_average":3.334,"vote_count":1,"width":1200,"height":1800}
    ]);
    for lang in ["de", "en"] {
        assert_eq!(
            best_image(&list, lang, K::Poster).as_deref(),
            Some("/1iEBScwr7ZWYo51ZXC27heV9pHk.jpg")
        );
    }
}

/// The details of a series take poster, backdrop and logo from the image lists in that order, not
/// from TMDB's own default pick.
#[tokio::test(flavor = "multi_thread")]
async fn series_details_pick_images_in_jellyfin_order() {
    let tv = r#"{"id":117057,"name":"Wer stiehlt mir die Show?","original_name":"Wer stiehlt mir die Show?",
      "poster_path":"/default.jpg","backdrop_path":"/defbd.jpg","first_air_date":"2021-01-05",
      "images":{"posters":[{"file_path":"/en.jpg","iso_639_1":"en","vote_average":9.0,"vote_count":9},
                           {"file_path":"/de.jpg","iso_639_1":"de","vote_average":1.0,"vote_count":1}],
                "backdrops":[{"file_path":"/bd-en.jpg","iso_639_1":"en","vote_average":9.0,"vote_count":9},
                             {"file_path":"/bd-none.jpg","iso_639_1":null,"vote_average":2.0,"vote_count":2}],
                "logos":[{"file_path":"/logo-en.png","iso_639_1":"en","vote_average":5.0,"vote_count":5}]}}"#;
    let m = Arc::new(MockTransport::new().route("/tv/117057", 200, tv));
    let d = german_client(&m).details(Kind::Tv, 117057).await.unwrap();
    assert_eq!(d.patch.title.as_deref(), Some("Wer stiehlt mir die Show?"));
    assert_eq!(d.poster.as_deref(), Some("/de.jpg"));
    assert_eq!(d.backdrop.as_deref(), Some("/bd-none.jpg"));
    assert_eq!(d.logo.as_deref(), Some("/logo-en.png"));
    assert!(seen(&m)[0].contains("include_image_language=de%2Cen%2Cnull"));
}

#[tokio::test(flavor = "multi_thread")]
async fn episode_still_and_season_poster_follow_the_image_order() {
    let ep = r#"{"id":1,"name":"Moritz Wagner, Carolin Kebekus und Knossi sind die neuen Show-Diebe","overview":"Heute",
      "still_path":"/default.jpg","air_date":"2021-01-05",
      "images":{"stills":[{"file_path":"/s-en.jpg","iso_639_1":"en","vote_average":9.0,"vote_count":9},
                          {"file_path":"/s-none.jpg","iso_639_1":null,"vote_average":1.0,"vote_count":1}]}}"#;
    let se = r#"{"id":544663,"name":"Staffel 12","overview":"x","poster_path":"/p-default.jpg",
      "images":{"posters":[{"file_path":"/p-de.jpg","iso_639_1":"de","vote_average":1.0,"vote_count":1}]}}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/tv/117057/season/12/episode/1", 200, ep)
            .route("/tv/117057/season/12", 200, se),
    );
    let c = german_client(&m);
    let e = c.episode(117057, 12, 1).await.unwrap();
    assert_eq!(e.backdrop.as_deref(), Some("/s-none.jpg"));
    assert!(
        e.patch
            .title
            .as_deref()
            .unwrap()
            .starts_with("Moritz Wagner")
    );
    let s = c.season(117057, 12).await.unwrap();
    assert_eq!(s.poster.as_deref(), Some("/p-de.jpg"));
}

#[test]
fn tba_and_friends_are_placeholders_without_a_number() {
    use crate::tmdb::is_placeholder_title as p;
    assert!(p("TBA", 3) && p(" tba ", 1) && p("TBD", 9) && p("To be announced", 2));
    assert!(!p("Tba Tomorrow", 3) && !p("5 Jahre TV total!", 3));
}

#[tokio::test(flavor = "multi_thread")]
async fn tmdb_tba_episode_title_is_dropped_so_the_file_title_stays() {
    let de = r#"{"id":1,"name":"TBA","overview":"","air_date":"2026-11-03"}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/tv/9/season/2/episode/1", 200, de)
            .route("/tv/9/season/2/episode/1", 200, de),
    );
    let d = german_client(&m).episode(9, 2, 1).await.unwrap();
    assert_eq!(d.patch.title, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn tvmaze_names_an_episode_by_number_then_by_date() {
    let by_number = r#"{"id":5,"name":"Puffi und die deutschen Stimmen von Hollywood","summary":"<p>Es geht um <b>Stimmen</b> &amp; mehr.</p>"}"#;
    let m = Arc::new(MockTransport::new().route("/shows/24345/episodebynumber", 200, by_number));
    let e = german_client(&m)
        .tvmaze_episode(24345, 2026, 34, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(e.title, "Puffi und die deutschen Stimmen von Hollywood");
    assert_eq!(e.overview.as_deref(), Some("Es geht um Stimmen & mehr."));
    // not on that number: the air date finds it, but only when it is unambiguous
    let m = Arc::new(
        MockTransport::new()
            .route("/shows/24345/episodebynumber", 404, "{}")
            .route(
                "/shows/24345/episodesbydate",
                200,
                r#"[{"id":6,"name":"5 Jahre TV total!","summary":null}]"#,
            ),
    );
    let e = german_client(&m)
        .tvmaze_episode(24345, 2026, 35, Some("2026-11-10"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(e.title, "5 Jahre TV total!");
    let m = Arc::new(
        MockTransport::new()
            .route("/shows/1/episodebynumber", 404, "{}")
            .route(
                "/shows/1/episodesbydate",
                200,
                r#"[{"name":"A"},{"name":"B"}]"#,
            ),
    );
    assert_eq!(
        german_client(&m)
            .tvmaze_episode(1, 1, 1, Some("2026-01-01"))
            .await
            .unwrap(),
        None
    );
    // a "TBA" or "Episode 4" on TVmaze is no title either
    let m = Arc::new(MockTransport::new().route(
        "/shows/1/episodebynumber",
        200,
        r#"{"name":"Episode 4"}"#,
    ));
    assert_eq!(
        german_client(&m)
            .tvmaze_episode(1, 1, 4, None)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tvmaze_show_id_by_tvdb_id_or_exact_name() {
    let show = r#"{"id":79813,"name":"Das Duell um die Geld","premiered":"2016-02-01"}"#;
    let redirect = HttpResponse::new(302, Vec::new())
        .with_header("location", "https://api.tvmaze.com/shows/79813");
    let m = Arc::new(MockTransport::new().route_response("/lookup/shows", redirect));
    let id = german_client(&m)
        .tvmaze_show_id(Some(311581), None, "The Battle for the Money", Some(2016))
        .await
        .unwrap();
    assert_eq!(id, Some(79813));
    let m = Arc::new(MockTransport::new().route(
        "/search/shows",
        200,
        &format!(r#"[{{"score":1,"show":{show}}}]"#),
    ));
    let id = german_client(&m)
        .tvmaze_show_id(None, None, "Das Duell um die Geld", Some(2016))
        .await
        .unwrap();
    assert_eq!(id, Some(79813));
    let id = german_client(&m)
        .tvmaze_show_id(None, None, "Das Duell um die Geld", Some(1990))
        .await
        .unwrap();
    assert_eq!(id, None);
}

/// TV total: the files say `S2026E34 - TBA`, TMDB has no season 2026, TVmaze has the title.
#[tokio::test(flavor = "multi_thread")]
async fn episode_named_tba_in_a_year_season_gets_its_tvmaze_title() {
    let f = Fix::new();
    let mk =
        |kind, parent: Option<Id>, key: &str, title: &str, n: Option<Numbers>, ids| ItemUpsert {
            library: f.lib,
            kind,
            parent: parent.map(ParentRef::Existing),
            existing: None,
            logical_key: key.into(),
            content_key: format!("ck:{key}"),
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: Some(1999),
            premiere_at: None,
            numbers: n,
            confidence: Confidence::Strict,
            provider_ids: ids,
            files: vec![],
        };
    let series = f
        .store
        .upsert_batch(vec![mk(
            ItemKind::Series,
            None,
            "tt",
            "TV Total",
            None,
            vec![(Provider::Tvdb, "146161".into())],
        )])
        .unwrap()[0];
    let season = f
        .store
        .upsert_batch(vec![mk(
            ItemKind::Season,
            Some(series),
            "tt-s",
            "Season 2026",
            Some(Numbers {
                season: Some(2026),
                ..Default::default()
            }),
            vec![],
        )])
        .unwrap()[0];
    let ep = f
        .store
        .upsert_batch(vec![mk(
            ItemKind::Episode,
            Some(season),
            "tt-e",
            "Episode 34",
            Some(Numbers {
                season: Some(2026),
                episode: Some(34),
                ..Default::default()
            }),
            vec![],
        )])
        .unwrap()[0];
    let m = Arc::new(
        MockTransport::new()
            .route_response(
                "/lookup/shows",
                HttpResponse::new(302, Vec::new())
                    .with_header("location", "https://api.tvmaze.com/shows/24345"),
            )
            .route(
                "/shows/24345/episodebynumber",
                200,
                r#"{"name":"Puffi und die deutschen Stimmen von Hollywood","summary":"<p>Hollywood.</p>"}"#,
            ),
    );
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(ep).await.unwrap();
    let e = f.row(ep);
    assert_eq!(e.title, "Puffi und die deutschen Stimmen von Hollywood");
    assert_eq!(e.overview.as_deref(), Some("Hollywood."));
}

// ---- SEC-S7: v4 bearer only, never `api_key` in a URL

#[tokio::test(flavor = "multi_thread")]
async fn sec_s7_v4_token_goes_in_the_header_only() {
    let m = tmdb_mock();
    let c = client(&m);
    let _ = c.search(Kind::Movie, "The Matrix", Some(1999)).await;
    let reqs = m.requests();
    assert!(!reqs.is_empty());
    for r in &reqs {
        let url = r.url.to_string();
        assert!(!url.contains("api_key") && !url.contains("eyJ"), "{url}");
    }
    let dump = seen(&m).join("\n");
    assert!(!dump.contains("eyJsecret"), "request debug leaks the token");
}

#[tokio::test(flavor = "multi_thread")]
async fn sec_s7_a_v3_key_still_works_as_fallback_without_a_header() {
    let m = tmdb_mock();
    let c = TmdbClient::with_rate(
        Shared(Arc::clone(&m)),
        Secret::new("0123456789abcdef0123456789abcdef"),
        "en-US",
        "US",
        1000,
    );
    let _ = c.search(Kind::Movie, "The Matrix", Some(1999)).await;
    let reqs = m.requests();
    assert!(
        !reqs.is_empty(),
        "an existing v3 key keeps metadata working"
    );
    assert!(
        crate::is_v4_token("eyJa.b.c") && !crate::is_v4_token("0123456789abcdef0123456789abcdef")
    );
}

// ---- SEC-2: no TMDB key value (v3 or v4) in an error, a Debug dump or a log line

/// A transport whose error text carries the whole request URL, the way a careless HTTP stack would.
struct LeakyFail;

impl HttpTransport for LeakyFail {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
        Err(swiftly_net::ErrorKind::Transport(
            swiftly_net::TransportReason::Other(format!(
                "error sending request for url ({})",
                r.url
            )),
        ))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sec_2_no_tmdb_key_value_in_errors_debug_or_logs() {
    for key in [
        "0123456789abcdef0123456789abcdef",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl",
    ] {
        let c = TmdbClient::with_rate(LeakyFail, Secret::new(key), "en-US", "US", 1000);
        let mut text = format!("{c:?} {:?}", Secret::new(key));
        let e = c.search(Kind::Movie, "The Matrix", Some(1999)).await;
        text.push_str(&format!("{e:?}"));
        if let Err(e) = &e {
            text.push_str(&e.to_string());
        }
        assert!(e.is_err());
        for d in [
            c.details(Kind::Movie, 603).await,
            c.details(Kind::Tv, 1).await,
        ] {
            text.push_str(&format!("{d:?}"));
        }
        assert!(!text.contains(key), "a TMDB key value leaked: {text}");
        assert!(!text.contains("api_key="), "{text}");
    }
}

// ---- one-time re-pick of TMDB pictures (image rule revision)

fn movie_with_posters(posters: &str) -> String {
    format!(
        r#"{{"id":603,"title":"The Matrix","original_title":"The Matrix","release_date":"1999-03-30",
          "poster_path":"/default.jpg","images":{{"posters":{posters}}}}}"#
    )
}

fn poster_route(m: MockTransport, name: &str) -> MockTransport {
    m.route_response(
        &format!("/t/p/original/{name}"),
        HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
    )
}

fn primary(f: &Fix, id: Id) -> Option<engine_domain::ImageRow> {
    ImageRepo::list(&f.store, ImageOwner::Item, id)
        .unwrap()
        .into_iter()
        .find(|i| i.kind == "primary")
}

#[tokio::test(flavor = "multi_thread")]
async fn image_rule_repicks_tmdb_pictures_once_and_leaves_other_sources_alone() {
    use crate::job::{IMAGE_RULE_KEY, IMAGE_RULE_REV};
    use std::time::Duration;
    let f = Fix::new();
    let ids = |n: &str| vec![(Provider::Tmdb, n.to_owned())];
    let (a, _) = f.add_movie("A", "The Matrix", Some(1999), ids("603"));
    let (b, dir_b) = f.add_movie("B", "Local Film", Some(2000), ids("603"));
    let (c, _) = f.add_movie("C", "Imported Film", Some(2001), ids("603"));
    // before: the fan poster won
    let old = movie_with_posters(
        r#"[{"file_path":"/fan.jpg","iso_639_1":null,"vote_average":0.0,"vote_count":0,"width":600,"height":901}]"#,
    );
    let m1 = Arc::new(poster_route(
        MockTransport::new().route("/movie/603", 200, &old),
        "fan.jpg",
    ));
    let job1 = MetaJob::new(f.env(), Some(client(&m1)));
    job1.run_item(a).await.unwrap();
    assert!(primary(&f, a).unwrap().path.ends_with("fan.jpg"));
    assert_eq!(primary(&f, a).unwrap().source, "tmdb");
    // B has a local poster, C an image from another source (an import)
    fs::write(dir_b.join("poster.jpg"), png_bytes()).unwrap();
    job1.run_item(b).await.unwrap();
    assert_eq!(primary(&f, b).unwrap().source, "local");
    let local_b = primary(&f, b).unwrap();
    let imported = engine_domain::ImageRow {
        source: "import".into(),
        ..primary(&f, a).unwrap()
    };
    let imported = engine_domain::ImageRow {
        id: Id::from_bytes([9; 16]),
        owner_id: c,
        ..imported
    };
    ImageRepo::set(&f.store, imported.clone()).unwrap();
    // now: the rule picks the voted English poster
    let new = movie_with_posters(
        r#"[{"file_path":"/fan.jpg","iso_639_1":null,"vote_average":0.0,"vote_count":0,"width":600,"height":901},
            {"file_path":"/clean.jpg","iso_639_1":"en","vote_average":3.3,"vote_count":1,"width":1200,"height":1800}]"#,
    );
    let m2 = Arc::new(poster_route(
        MockTransport::new().route("/movie/603", 200, &new),
        "clean.jpg",
    ));
    let job2 = MetaJob::new(f.env(), Some(client(&m2)));
    let playing: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
    let n = job2
        .apply_image_rule(
            Arc::clone(&playing),
            Duration::ZERO,
            Duration::from_millis(5),
        )
        .await
        .unwrap();
    assert_eq!(n, Some(1));
    assert!(primary(&f, a).unwrap().path.ends_with("clean.jpg"));
    assert_eq!(primary(&f, b).unwrap(), local_b);
    assert_eq!(
        ImageRepo::list(&f.store, ImageOwner::Item, c).unwrap(),
        vec![imported]
    );
    assert_eq!(
        SettingRepo::get(&f.store, IMAGE_RULE_KEY).unwrap(),
        Some(serde_json::Value::from(IMAGE_RULE_REV))
    );
    // runs once: the second call asks nobody
    let asked = m2.requests().len();
    assert_eq!(
        job2.apply_image_rule(playing, Duration::ZERO, Duration::from_millis(5))
            .await
            .unwrap(),
        None
    );
    assert_eq!(m2.requests().len(), asked);
}

#[tokio::test(flavor = "multi_thread")]
async fn image_rule_waits_while_someone_plays_and_retries_after_an_error() {
    use crate::job::IMAGE_RULE_KEY;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;
    let f = Fix::new();
    let (a, _) = f.add_movie(
        "A",
        "The Matrix",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    let one = movie_with_posters(
        r#"[{"file_path":"/p.jpg","iso_639_1":"en","vote_average":1.0,"vote_count":1,"width":1200,"height":1800}]"#,
    );
    let ok = Arc::new(poster_route(
        MockTransport::new().route("/movie/603", 200, &one),
        "p.jpg",
    ));
    MetaJob::new(f.env(), Some(client(&ok)))
        .run_item(a)
        .await
        .unwrap();
    // TMDB down: the pass fails and stores nothing
    let down = Arc::new(MockTransport::new().route("/movie/603", 503, "{}"));
    let job = MetaJob::new(f.env(), Some(client(&down)));
    let never: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
    assert!(
        job.apply_image_rule(never, Duration::ZERO, Duration::from_millis(5))
            .await
            .is_err()
    );
    assert_eq!(SettingRepo::get(&f.store, IMAGE_RULE_KEY).unwrap(), None);
    // someone plays for the first 3 looks, then stops: the pass waits, then finishes
    let looks = Arc::new(AtomicU32::new(0));
    let l = Arc::clone(&looks);
    let playing: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(move || l.fetch_add(1, Ordering::SeqCst) < 3);
    let job = MetaJob::new(f.env(), Some(client(&ok)));
    let n = job
        .apply_image_rule(playing, Duration::ZERO, Duration::from_millis(5))
        .await
        .unwrap();
    assert_eq!(n, Some(0));
    assert!(looks.load(Ordering::SeqCst) >= 4);
    assert!(
        SettingRepo::get(&f.store, IMAGE_RULE_KEY)
            .unwrap()
            .is_some()
    );
}

#[test]
fn scan2_episode_nfo_airs_info_reaches_the_patch() {
    let xml = |tags: &str| {
        format!(
            "<episodedetails><title>S</title><season>0</season><episode>2</episode>{tags}</episodedetails>"
        )
    };
    let before = nfo::parse(
        xml("<airsbefore_season>2</airsbefore_season><airsbefore_episode>4</airsbefore_episode>")
            .as_bytes(),
    )
    .unwrap();
    assert_eq!(before.to_patch().airs, Some((Some(2), Some(4), None)));
    let after = nfo::parse(xml("<airsafter_season>1</airsafter_season>").as_bytes()).unwrap();
    assert_eq!(after.to_patch().airs, Some((None, None, Some(1))));
    // Kodi names (display = airs before); a plain special says nothing.
    let kodi = nfo::parse(
        xml("<displayseason>1</displayseason><displayepisode>3</displayepisode>").as_bytes(),
    )
    .unwrap();
    assert_eq!(kodi.to_patch().airs, Some((Some(1), Some(3), None)));
    assert_eq!(
        nfo::parse(xml("").as_bytes()).unwrap().to_patch().airs,
        None
    );
    // The NFO wins over online data in the merged patch.
    let merged = crate::job::overlay(after.to_patch(), engine_domain::MetaPatch::default());
    assert_eq!(merged.airs, Some((None, None, Some(1))));
}

// ---- IDENT-1: re-match by hand, edited fields, a picture chosen by hand

const MOVIE_604: &str = r#"{"id":604,"title":"The Matrix Reloaded","original_title":"The Matrix Reloaded","overview":"The sequel.","release_date":"2003-05-15","vote_average":7.0,"vote_count":900,"poster_path":"/poster604.jpg","genres":[{"id":28,"name":"Action"}]}"#;
const IMAGES_603: &str = r#"{"id":603,"posters":[{"file_path":"/poster603.jpg","width":2000,"height":3000,"iso_639_1":"en","vote_average":5.5,"vote_count":10},{"file_path":"/alt603.jpg","width":1000,"height":1500,"iso_639_1":"de","vote_average":6.1,"vote_count":3},{"file_path":"http://evil.example/x.jpg","width":1,"height":1}],"backdrops":[{"file_path":"/back603.jpg","width":3840,"height":2160,"vote_average":5.0,"vote_count":5}],"logos":[]}"#;

fn ident_mock() -> Arc<MockTransport> {
    let png = || HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png");
    Arc::new(
        MockTransport::new()
            .route("/search/movie", 200, SEARCH)
            .route("/movie/603", 200, MOVIE)
            .route("/movie/604", 200, MOVIE_604)
            .route("/movie/603/images", 200, IMAGES_603)
            .route_response("/t/p/original/poster603.jpg", png())
            .route_response("/t/p/w1280/back603.jpg", png())
            .route_response("/t/p/w500/logo603.png", png())
            .route_response("/t/p/w185/keanu.jpg", png())
            .route_response("/t/p/original/poster604.jpg", png())
            .route_response("/t/p/original/alt603.jpg", png()),
    )
}

fn kinds_of(f: &Fix, id: Id) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = ImageRepo::list(&f.store, ImageOwner::Item, id)
        .unwrap()
        .into_iter()
        .filter(|i| i.idx == 0)
        .map(|i| (i.kind, i.source))
        .collect();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn ident01_identify_rematches_replaces_pictures_and_locks_the_choice() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "Wrong Film (2003)",
        "Wrong Film",
        Some(2003),
        vec![(Provider::Tmdb, "603".into())],
    );
    let m = ident_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    // First the automatic match lands on 603 (the search answers 603).
    job.run_item(id).await.unwrap();
    assert_eq!(f.row(id).title, "The Matrix");
    assert_eq!(
        kinds_of(&f, id),
        [
            ("backdrop".into(), "tmdb".into()),
            ("logo".into(), "tmdb".into()),
            ("primary".into(), "tmdb".into())
        ]
    );
    // An administrator says: it is 604. Title, genres and pictures follow; the old backdrop and
    // logo (604 has none) are gone, not left behind.
    f.store
        .set_locked_fields(id, vec!["overview".into()])
        .unwrap();
    job.identify(id, 604).await.unwrap();
    let r = f.row(id);
    assert_eq!(r.title, "The Matrix Reloaded");
    assert_eq!(r.year, Some(2003));
    assert_eq!(
        r.overview.as_deref(),
        Some("A hacker learns the nature of his world.")
    ); // locked
    assert_eq!(kinds_of(&f, id), [("primary".into(), "tmdb".into())]);
    let refs = ProviderRefRepo::list(&f.store, id).unwrap();
    let t = refs.iter().find(|x| x.provider == Provider::Tmdb).unwrap();
    assert_eq!((t.external_id.as_str(), t.confidence), ("604", Some(1.0)));
    // An automatic refresh, even with an NFO that names 603, stays on 604.
    let (id2, d) = f.add_movie("Other (2001)", "Other", Some(2001), vec![]);
    fs::write(d.join("movie.nfo"), NFO_MOVIE).unwrap();
    job.identify(id2, 604).await.unwrap();
    let before = m.requests().len();
    job.run_item(id2).await.unwrap();
    let after = seen(&m)[before..].join("\n");
    assert!(
        after.contains("/movie/604") && !after.contains("/movie/603"),
        "{after}"
    );
    // The NFO's own text still wins; the id stays the chosen one.
    let refs = ProviderRefRepo::list(&f.store, id2).unwrap();
    let t = refs.iter().find(|x| x.provider == Provider::Tmdb).unwrap();
    assert_eq!(t.external_id, "604");
}

#[tokio::test(flavor = "multi_thread")]
async fn ident02_an_unknown_id_changes_nothing() {
    let f = Fix::new();
    let (id, _) = f.add_movie("The Matrix (1999)", "The Matrix", Some(1999), vec![]);
    let m = Arc::new(
        MockTransport::new()
            .route("/search/movie", 200, SEARCH)
            .route("/movie/603", 200, MOVIE)
            .route("/movie/999", 404, "{}")
            .route_response(
                "/t/p/original/poster603.jpg",
                HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png"),
            ),
    );
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let before = kinds_of(&f, id);
    assert!(job.identify(id, 999).await.is_err());
    assert_eq!(kinds_of(&f, id), before);
    assert_eq!(f.row(id).title, "The Matrix");
}

#[tokio::test(flavor = "multi_thread")]
async fn ident03_remote_images_list_and_a_chosen_picture_survives_refreshes() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "The Matrix (1999)",
        "The Matrix",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    let m = ident_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let list = job.remote_images(id, "primary").await.unwrap();
    // The library language (en) first, the foreign path never listed.
    assert_eq!(
        list.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
        ["/poster603.jpg", "/alt603.jpg"]
    );
    assert_eq!(job.remote_images(id, "").await.unwrap().len(), 3);
    // Choosing: only a plain TMDB file name, from the fixed host.
    assert!(
        job.set_remote_image(id, "primary", "http://evil.example/x.jpg")
            .await
            .is_err()
    );
    assert!(
        job.set_remote_image(id, "poster-ish", "/alt603.jpg")
            .await
            .is_err()
    );
    job.set_remote_image(id, "primary", "/alt603.jpg")
        .await
        .unwrap();
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    let p = imgs
        .iter()
        .find(|i| i.kind == "primary" && i.idx == 0)
        .unwrap();
    assert_eq!(p.source, "user");
    assert!(p.path.ends_with("alt603.jpg"));
    // Refresh and the one-time re-pick leave it alone; the other kinds stay TMDB's.
    job.run_item(id).await.unwrap();
    job.repick_images(id).await.unwrap();
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    let p = imgs
        .iter()
        .find(|i| i.kind == "primary" && i.idx == 0)
        .unwrap();
    assert!(p.source == "user" && p.path.ends_with("alt603.jpg"));
    assert!(
        imgs.iter()
            .any(|i| i.kind == "backdrop" && i.source == "tmdb")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ident04_a_hand_edit_is_written_locked_and_survives_refreshes() {
    let f = Fix::new();
    let (id, _) = f.add_movie(
        "The Matrix (1999)",
        "The Matrix",
        Some(1999),
        vec![(Provider::Tmdb, "603".into())],
    );
    let m = ident_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    // Even a field that is locked already can be edited again, and the edit is locked.
    f.store
        .set_locked_fields(id, vec!["overview".into()])
        .unwrap();
    let written = f
        .store
        .edit_meta(
            id,
            MetaPatch {
                title: Some("Matrix, The".into()),
                sort_title: Some("matrix 1".into()),
                overview: Some("Mine".into()),
                year: Some(2000),
                genres: Some(vec!["Drama".into()]),
                community_rating: Some(9.0),
                ..Default::default()
            },
            vec!["overview".into()],
            NOW,
        )
        .unwrap();
    assert!(written.contains(&"title".to_owned()) && written.contains(&"genres".to_owned()));
    let r = f.row(id);
    assert_eq!(
        (
            r.title.as_str(),
            r.sort_title.as_str(),
            r.year,
            r.community_rating
        ),
        ("Matrix, The", "matrix 1", Some(2000), Some(9.0))
    );
    for f_ in [
        "title",
        "sort_title",
        "overview",
        "year",
        "genres",
        "community_rating",
    ] {
        assert!(r.locked_fields.iter().any(|l| l == f_), "{f_} not locked");
    }
    // Refresh: nothing the person set moves.
    job.run_item(id).await.unwrap();
    let r = f.row(id);
    assert_eq!(
        (
            r.title.as_str(),
            r.sort_title.as_str(),
            r.overview.as_deref(),
            r.year
        ),
        ("Matrix, The", "matrix 1", Some("Mine"), Some(2000))
    );
    assert_eq!(f.store.values(id, "genre").unwrap(), ["Drama"]);
    assert_eq!(r.community_rating, Some(9.0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_uploaded_picture_survives_a_refresh_at_every_index() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Film (2001)", "Film", Some(2001), vec![]);
    fs::write(dir.join("fanart.png"), png_bytes()).unwrap();
    fs::write(dir.join("fanart1.png"), png_bytes()).unwrap();
    let m = ident_mock();
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let mut mine = ImageRepo::list(&f.store, ImageOwner::Item, id)
        .unwrap()
        .into_iter()
        .find(|i| i.kind == "backdrop" && i.idx == 1)
        .unwrap();
    let up = dir.join("uploaded.png");
    fs::write(&up, png_bytes()).unwrap();
    mine.source = "user".into();
    mine.path = up.to_string_lossy().into_owned();
    ImageRepo::set(&f.store, mine).unwrap();
    job.run_item(id).await.unwrap();
    let after = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    let b1 = after
        .iter()
        .find(|i| i.kind == "backdrop" && i.idx == 1)
        .unwrap();
    assert!(
        b1.source == "user" && b1.path.ends_with("uploaded.png"),
        "{b1:?}"
    );
}

// ---- MusicBrainz (never the real server: recorded answers through MockTransport) ----

const MB_ARTIST: &str = r#"{"artists":[{"id":"11111111-2222-3333-4444-555555555555","score":100,"name":"The Band"},{"id":"99999999-2222-3333-4444-555555555555","score":60,"name":"The Bandits"}]}"#;
const MB_RELEASE: &str = r#"{"releases":[{"id":"aaaaaaaa-2222-3333-4444-555555555555","score":100,"title":"Big Record","release-group":{"id":"bbbbbbbb-2222-3333-4444-555555555555"}}]}"#;

fn music_fix() -> (Fix, Id, Id) {
    let f = Fix::new();
    let root = fs::canonicalize(f.dir.path().join("movies")).unwrap();
    let lib = f
        .store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: NOW,
        })
        .unwrap()
        .id;
    let up = |kind, title: &str, parent, ids| ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{title}-lk"),
        content_key: format!("{title}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: ids,
        files: vec![],
    };
    let ids = f
        .store
        .upsert_batch(vec![
            up(ItemKind::Artist, "The Band", None, vec![]),
            up(
                ItemKind::Album,
                "Big Record",
                Some(ParentRef::InBatch(0)),
                vec![],
            ),
        ])
        .unwrap();
    (f, ids[0], ids[1])
}

fn mb_job(f: &Fix, m: &Arc<MockTransport>) -> crate::musicbrainz::MusicBrainzJob<Shared> {
    crate::musicbrainz::MusicBrainzJob::new(
        f.env(),
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(m)), 1000),
    )
}

#[tokio::test]
async fn musicbrainz_ids_are_looked_up_by_name_cached_and_named_in_the_user_agent() {
    let (f, artist, album) = music_fix();
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, MB_ARTIST)
            .route("/ws/2/release", 200, MB_RELEASE),
    );
    let job = mb_job(&f, &m);
    let p = job.run_pass(10, &|| true).await.unwrap();
    assert_eq!((p.requests, p.found, p.stopped), (2, 2, false));
    let has = |id: Id, prov: Provider| {
        f.row(id)
            .provider_ids
            .iter()
            .any(|(p, v)| *p == prov && v.len() == 36)
    };
    assert!(has(artist, Provider::MusicBrainzArtist));
    assert!(has(album, Provider::MusicBrainzAlbum));
    assert!(has(album, Provider::MusicBrainzReleaseGroup));
    let log: Vec<String> = m.requests().iter().map(|r| format!("{r:?}")).collect();
    assert!(
        log.iter()
            .all(|l| l.contains("musicbrainz.org") && l.contains("Swiftly-Engine/")),
        "{log:?}"
    );
    // Everything has its ids now: a second pass asks nothing.
    let p = job.run_pass(10, &|| true).await.unwrap();
    assert_eq!(p.requests, 0);
    assert_eq!(m.requests().len(), 2);
}

#[tokio::test]
async fn musicbrainz_tag_ids_win_and_a_closed_window_asks_nothing() {
    let (f, artist, _) = music_fix();
    let m = Arc::new(MockTransport::new().route("/ws/2/artist", 200, MB_ARTIST));
    let job = mb_job(&f, &m);
    let p = job.run_pass(10, &|| false).await.unwrap();
    assert_eq!(p.requests, 0);
    assert!(m.requests().is_empty());
    // An id that came from a file tag is never replaced by a name match.
    ProviderRefRepo::set(
        &f.store,
        engine_domain::ProviderRef {
            item_id: artist,
            provider: Provider::MusicBrainzArtist,
            external_id: "deadbeef-2222-3333-4444-555555555555".into(),
            confidence: None,
            fetched_at: NOW,
        },
    )
    .unwrap();
    let _ = job.run_pass(10, &|| true).await.unwrap();
    assert!(f.row(artist).provider_ids.contains(&(
        Provider::MusicBrainzArtist,
        "deadbeef-2222-3333-4444-555555555555".into()
    )));
}

#[tokio::test]
async fn musicbrainz_misses_are_remembered_and_a_busy_server_stops_the_pass() {
    let (f, _, _) = music_fix();
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, r#"{"artists":[{"id":"11111111-2222-3333-4444-555555555555","score":100,"name":"Somebody Else"}]}"#)
            .route("/ws/2/release", 200, r#"{"releases":[]}"#),
    );
    let job = mb_job(&f, &m);
    let p = job.run_pass(10, &|| true).await.unwrap();
    assert_eq!((p.requests, p.found), (2, 0));
    // The names that found nothing are not asked again.
    assert_eq!(job.run_pass(10, &|| true).await.unwrap().requests, 0);
    let (f2, _, _) = music_fix();
    let busy = Arc::new(MockTransport::new().route("/ws/2/artist", 503, "{}"));
    let p = mb_job(&f2, &busy).run_pass(10, &|| true).await.unwrap();
    assert!(p.stopped);
    assert_eq!(busy.requests().len(), 1);
}

#[tokio::test]
async fn musicbrainz_two_artists_with_one_name_is_a_miss_that_is_remembered() {
    let (f, artist, _) = music_fix();
    let two = r#"{"artists":[{"id":"11111111-2222-3333-4444-555555555555","score":100,"name":"The Band"},{"id":"22222222-2222-3333-4444-555555555555","score":98,"name":"the band"}]}"#;
    let m = Arc::new(MockTransport::new().route("/ws/2/artist", 200, two).route(
        "/ws/2/release",
        200,
        r#"{"releases":[]}"#,
    ));
    let job = mb_job(&f, &m);
    job.run_pass(10, &|| true).await.unwrap();
    assert!(
        !f.row(artist)
            .provider_ids
            .iter()
            .any(|(p, _)| *p == Provider::MusicBrainzArtist)
    );
    assert_eq!(job.run_pass(10, &|| true).await.unwrap().requests, 0);
}

const LISA: &str = "11111111-2222-3333-4444-555555555555";
const LISA_JP: &str = "22222222-2222-3333-4444-555555555555";
/// As MusicBrainz answered for LISA of BLACKPINK on 01.01.2027.
const MB_LISA: &str = r#"{"artists":[
    {"id":"22222222-2222-3333-4444-555555555555","score":100,"name":"LiSA"},
    {"id":"11111111-2222-3333-4444-555555555555","score":85,"name":"LISA"}]}"#;

/// The artist LISA with these songs on one album.
fn lisa_fix(album: &str, songs: &[&str]) -> (Fix, Id, Id) {
    let (f, ..) = music_fix();
    let lib = LibraryRepo::list(&f.store).unwrap()[0].id;
    let up = |kind, title: &str, parent| ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{title}-lk"),
        content_key: format!("{title}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    };
    let mut all = vec![
        up(ItemKind::Artist, "LISA", None),
        up(ItemKind::Album, album, Some(ParentRef::InBatch(0))),
    ];
    for s in songs {
        all.push(up(ItemKind::Track, s, Some(ParentRef::InBatch(1))));
    }
    let ids = f.store.upsert_batch(all).unwrap();
    (f, ids[0], ids[1])
}

fn made(list: &str, things: &[(&str, &str)]) -> String {
    let one = |(title, by): &(&str, &str)| serde_json::json!({"title": title, "artist-credit": [{"artist": {"id": by}}]});
    serde_json::json!({ list: things.iter().map(one).collect::<Vec<_>>() }).to_string()
}

fn artist_ref(f: &Fix, id: Id) -> Option<(String, Option<f64>)> {
    let all = ProviderRefRepo::list(&f.store, id).unwrap().into_iter();
    let mut all = all.filter(|r| r.provider == Provider::MusicBrainzArtist);
    all.next().map(|r| (r.external_id, r.confidence))
}

/// An untagged LISA is not LiSA because MusicBrainz scores her higher: what the library holds
/// decides, also against an id an older version guessed.
#[tokio::test]
async fn musicbrainz_of_two_by_one_name_the_albums_and_songs_decide() {
    let (f, lisa, album) = lisa_fix("Alter Ego", &["Rockstar", "Moonlit Floor", "Intro"]);
    ProviderRefRepo::set(
        &f.store,
        engine_domain::ProviderRef {
            item_id: lisa,
            provider: Provider::MusicBrainzArtist,
            external_id: LISA_JP.into(),
            confidence: Some(0.8),
            fetched_at: NOW,
        },
    )
    .unwrap();
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, MB_LISA)
            .route(
                "/ws/2/release-group",
                200,
                &made("release-groups", &[("Alter Ego", LISA)]),
            )
            .route(
                "/ws/2/recording",
                200,
                &made(
                    "recordings",
                    &[
                        ("Rockstar", LISA),
                        ("Intro", LISA_JP),
                        ("Moonlit Floor", LISA),
                    ],
                ),
            )
            .route("/ws/2/release", 200, r#"{"releases":[]}"#),
    );
    let job = mb_job(&f, &m);
    job.run_pass(20, &|| true).await.unwrap();
    assert_eq!(artist_ref(&f, lisa), Some((LISA.into(), Some(0.85))));
    // Her album is looked for among hers alone.
    let asked: Vec<String> = m.requests().iter().map(|r| format!("{r:?}")).collect();
    assert!(
        asked.iter().any(|r| r.contains("arid") && r.contains(LISA)),
        "{asked:?} {album:?}"
    );
    assert_eq!(job.run_pass(20, &|| true).await.unwrap().requests, 0);
}

/// Nothing tells them apart: no id, and the one an older version guessed goes.
#[tokio::test]
async fn musicbrainz_of_two_by_one_name_nobody_is_guessed() {
    for recordings in [
        made("recordings", &[]),
        // One song alone is chance.
        made("recordings", &[("Rockstar", LISA)]),
        // Songs of both in one entry.
        made(
            "recordings",
            &[
                ("Rockstar", LISA),
                ("Crossing Field", LISA_JP),
                ("Gurenge", LISA_JP),
            ],
        ),
    ] {
        let (f, lisa, _) = lisa_fix("Best", &["Rockstar", "Crossing Field", "Gurenge"]);
        ProviderRefRepo::set(
            &f.store,
            engine_domain::ProviderRef {
                item_id: lisa,
                provider: Provider::MusicBrainzArtist,
                external_id: LISA_JP.into(),
                confidence: Some(0.8),
                fetched_at: NOW,
            },
        )
        .unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route("/ws/2/artist", 200, MB_LISA)
                .route("/ws/2/release-group", 200, r#"{"release-groups":[]}"#)
                .route("/ws/2/recording", 200, &recordings)
                .route("/ws/2/release", 200, r#"{"releases":[]}"#),
        );
        let job = mb_job(&f, &m);
        job.run_pass(20, &|| true).await.unwrap();
        assert_eq!(artist_ref(&f, lisa), None, "{recordings}");
        assert_eq!(job.run_pass(20, &|| true).await.unwrap().requests, 0);
    }
}

/// The library has both as one: the albums say who made them, and the next scan files them there.
#[tokio::test]
async fn musicbrainz_two_who_are_one_in_the_library_are_told_apart_by_their_albums() {
    let (f, lisa, alter) = lisa_fix("Alter Ego", &["Rockstar", "Moonlit Floor"]);
    let lib = LibraryRepo::list(&f.store).unwrap()[0].id;
    let up = |kind, title: &str, parent| ItemUpsert {
        library: lib,
        kind,
        parent: Some(parent),
        existing: None,
        logical_key: format!("{title}-lk"),
        content_key: format!("{title}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    };
    let more = vec![
        up(ItemKind::Album, "LANDER", ParentRef::Existing(lisa)),
        up(ItemKind::Track, "Homura", ParentRef::InBatch(0)),
        up(ItemKind::Album, "Demo", ParentRef::Existing(lisa)),
        up(ItemKind::Track, "Nobody Knows This", ParentRef::InBatch(2)),
    ];
    let more = f.store.upsert_batch(more).unwrap();
    let albums = made(
        "release-groups",
        &[("Alter Ego", LISA), ("LANDER", LISA_JP)],
    );
    let songs = made(
        "recordings",
        &[
            ("Rockstar", LISA),
            ("Moonlit Floor", LISA),
            ("Homura", LISA_JP),
        ],
    );
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, MB_LISA)
            .route("/ws/2/release-group", 200, &albums)
            .route("/ws/2/recording", 200, &songs)
            .route("/ws/2/release", 200, r#"{"releases":[]}"#),
    );
    let job = mb_job(&f, &m);
    job.run_pass(20, &|| true).await.unwrap();
    let by = |album: Id| {
        let refs = ProviderRefRepo::list(&f.store, album).unwrap();
        let mut refs = refs.into_iter();
        refs.find(|r| r.provider == Provider::MusicBrainzAlbumArtist)
            .map(|r| r.external_id)
    };
    assert_eq!(by(alter).as_deref(), Some(LISA));
    assert_eq!(by(more[0]).as_deref(), Some(LISA_JP));
    assert_eq!(by(more[2]), None, "nobody knows whose that is");
    assert_eq!(artist_ref(&f, lisa), None);
    assert_eq!(job.run_pass(20, &|| true).await.unwrap().requests, 0);
}

/// An accent makes no other name, however low the other one is scored.
#[tokio::test]
async fn musicbrainz_an_accent_does_not_make_a_name_the_only_one() {
    let (f, artist, _) = music_fix();
    let two = r#"{"artists":[{"id":"11111111-2222-3333-4444-555555555555","score":100,"name":"The Band"},{"id":"22222222-2222-3333-4444-555555555555","score":41,"name":"Thé Bánd"}]}"#;
    let m = Arc::new(MockTransport::new().route("/ws/2/artist", 200, two));
    mb_job(&f, &m).run_pass(10, &|| true).await.unwrap();
    assert_eq!(artist_ref(&f, artist), None);
}

#[tokio::test]
async fn musicbrainz_a_release_group_from_a_tag_decides_between_two_albums() {
    let (f, _, album) = music_fix();
    let two = r#"{"releases":[
        {"id":"aaaaaaaa-2222-3333-4444-555555555555","score":100,"title":"Big Record","release-group":{"id":"bbbbbbbb-2222-3333-4444-555555555555"}},
        {"id":"cccccccc-2222-3333-4444-555555555555","score":99,"title":"Big Record","release-group":{"id":"dddddddd-2222-3333-4444-555555555555"}}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/ws/2/artist", 200, MB_ARTIST)
            .route("/ws/2/release", 200, two),
    );
    // Without a hint two release groups share the name: no answer.
    mb_job(&f, &m).run_pass(10, &|| true).await.unwrap();
    assert!(
        !f.row(album)
            .provider_ids
            .iter()
            .any(|(p, _)| *p == Provider::MusicBrainzAlbum)
    );
    // With the group from a tag the matching release is taken, and the tag id stays.
    let (f, _, album) = music_fix();
    ProviderRefRepo::set(
        &f.store,
        engine_domain::ProviderRef {
            item_id: album,
            provider: Provider::MusicBrainzReleaseGroup,
            external_id: "dddddddd-2222-3333-4444-555555555555".into(),
            confidence: None,
            fetched_at: NOW,
        },
    )
    .unwrap();
    mb_job(&f, &m).run_pass(10, &|| true).await.unwrap();
    let ids = f.row(album).provider_ids;
    assert!(
        ids.contains(&(
            Provider::MusicBrainzAlbum,
            "cccccccc-2222-3333-4444-555555555555".into()
        )),
        "{ids:?}"
    );
    assert!(
        ids.contains(&(
            Provider::MusicBrainzReleaseGroup,
            "dddddddd-2222-3333-4444-555555555555".into()
        )),
        "{ids:?}"
    );
}

#[tokio::test]
async fn musicbrainz_a_lookup_never_replaces_a_sure_id_even_when_it_loses_a_race() {
    let (f, _, album) = music_fix();
    let set = |id: &str, conf: Option<f64>| {
        ProviderRefRepo::set_if_unsure(
            &f.store,
            engine_domain::ProviderRef {
                item_id: album,
                provider: Provider::MusicBrainzReleaseGroup,
                external_id: id.into(),
                confidence: conf,
                fetched_at: NOW,
            },
        )
        .unwrap()
    };
    assert!(set("dddddddd-2222-3333-4444-555555555555", Some(0.8)));
    assert!(set("eeeeeeee-2222-3333-4444-555555555555", Some(0.8)));
    // A scan stores the tag id; a look-up that was already on its way finds the row sure.
    ProviderRefRepo::set(
        &f.store,
        engine_domain::ProviderRef {
            item_id: album,
            provider: Provider::MusicBrainzReleaseGroup,
            external_id: "bbbbbbbb-2222-3333-4444-555555555555".into(),
            confidence: None,
            fetched_at: NOW,
        },
    )
    .unwrap();
    assert!(!set("ffffffff-2222-3333-4444-555555555555", Some(0.8)));
    assert!(f.row(album).provider_ids.contains(&(
        Provider::MusicBrainzReleaseGroup,
        "bbbbbbbb-2222-3333-4444-555555555555".into()
    )));
}

#[tokio::test]
async fn musicbrainz_429_pauses_for_retry_after_and_the_pause_doubles() {
    let (f, _, _) = music_fix();
    let m = Arc::new(MockTransport::new().route_response(
        "/ws/2/artist",
        HttpResponse::new(429, b"{}".to_vec()).with_header("retry-after", "7200"),
    ));
    let job = mb_job(&f, &m);
    assert!(job.run_pass(10, &|| true).await.unwrap().stopped);
    assert_eq!(m.requests().len(), 1);
    // Paused: the next passes do not even ask.
    assert!(job.run_pass(10, &|| true).await.unwrap().stopped);
    assert_eq!(m.requests().len(), 1);
    let v = SettingRepo::get(&f.store, "mb.pause").unwrap().unwrap();
    assert_eq!(v["until"].as_i64().unwrap(), NOW + 7_200_000);
    // Without Retry-After: an hour first, then twice that.
    let (f2, _, _) = music_fix();
    let busy = Arc::new(MockTransport::new().route("/ws/2/artist", 503, "{}"));
    mb_job(&f2, &busy).run_pass(10, &|| true).await.unwrap();
    let v = SettingRepo::get(&f2.store, "mb.pause").unwrap().unwrap();
    assert_eq!(v["until"].as_i64().unwrap(), NOW + 3_600_000);
}

// ---- anime: absolute episode numbers mapped by the job

#[tokio::test(flavor = "multi_thread")]
async fn abs_only_episode_is_mapped_to_its_real_season_and_keeps_its_id() {
    let f = Fix::new();
    let series = f.item(ItemKind::Series, None, "sx", "Breaking Bad", None, None);
    ProviderRefRepo::set(
        &f.store,
        engine_domain::ProviderRef {
            item_id: series,
            provider: Provider::Tmdb,
            external_id: "1396".into(),
            confidence: None,
            fetched_at: NOW,
        },
    )
    .unwrap();
    let season1 = f.item(
        ItemKind::Season,
        Some(series),
        "sx:S1",
        "Season 1",
        Some(Numbers {
            season: Some(1),
            ..Default::default()
        }),
        None,
    );
    let stand_in = Numbers {
        season: Some(1),
        episode: Some(2),
        abs_episode: Some(2),
        abs_provisional: true,
        ..Default::default()
    };
    let ep = f.item(
        ItemKind::Episode,
        Some(season1),
        "sx:A2",
        "Episode 2",
        Some(stand_in),
        None,
    );
    // A real S/E from the file name that happens to carry the same absolute number.
    let named = f.item(
        ItemKind::Episode,
        Some(season1),
        "sx:S1E5",
        "Episode 5",
        Some(Numbers {
            season: Some(1),
            episode: Some(5),
            abs_episode: Some(2),
            ..Default::default()
        }),
        None,
    );
    assert_eq!(f.store.abs_state(ep).unwrap(), Some(false));
    assert_eq!(f.store.abs_state(named).unwrap(), None);
    let groups = r#"{"id":1396,"results":[{"id":"abc123","type":2,"episode_count":2}]}"#;
    let group = r#"{"id":"abc123","type":2,"groups":[{"order":1,"episodes":[
        {"season_number":1,"episode_number":1,"order":0},
        {"season_number":2,"episode_number":1,"order":1}]}]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route("/tv/1396/episode_groups", 200, groups)
            .route("/tv/episode_group/abc123", 200, group)
            .route("/tv/1396/season/2/episode/1", 200, EP)
            .route("/tv/1396/season/1/episode/5", 404, "{}")
            .route("/tv/1396", 200, TV),
    );
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(ep).await.unwrap();
    job.run_item(named).await.unwrap();

    // Same id, now S2E1 under a Season 2 item of the same series.
    let e = f.row(ep);
    let n = e.numbers.unwrap();
    assert_eq!(
        (n.season, n.episode, n.abs_episode),
        (Some(2), Some(1), Some(2))
    );
    assert_eq!(e.content_key, "ck:sx:A2");
    let parent = f.row(e.parent_id.unwrap());
    assert_eq!(parent.kind, ItemKind::Season);
    assert_eq!(parent.numbers.unwrap().season, Some(2));
    assert_eq!(parent.parent_id, Some(series));
    assert_eq!(f.store.abs_state(ep).unwrap(), Some(true));
    assert_eq!(e.overview.as_deref(), Some("Walter White starts cooking."));
    // The number from the file name stays.
    let n = f.row(named).numbers.unwrap();
    assert_eq!((n.season, n.episode), (Some(1), Some(5)));

    // One map fetch for the series, however many episodes use it.
    let groups_calls = seen(&m)
        .iter()
        .filter(|r| r.contains("episode_groups"))
        .count();
    assert_eq!(groups_calls, 1);

    // A rescan sends the stand-in again: the mapped place stays.
    f.store
        .upsert_batch(vec![ItemUpsert {
            library: f.lib,
            kind: ItemKind::Episode,
            parent: Some(ParentRef::Existing(season1)),
            existing: Some(ep),
            logical_key: "sx:A2".into(),
            content_key: "ck:sx:A2".into(),
            title: "Episode 2".into(),
            original_title: None,
            sort_title: "episode 2".into(),
            year: None,
            premiere_at: None,
            numbers: Some(stand_in),
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        }])
        .unwrap();
    let e = f.row(ep);
    let n = e.numbers.unwrap();
    assert_eq!((n.season, n.episode), (Some(2), Some(1)));
    assert_eq!(f.row(e.parent_id.unwrap()).numbers.unwrap().season, Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_stand_ins_fetch_the_absolute_map_once_and_a_failure_is_remembered() {
    let f = Fix::new();
    let series = f.item(ItemKind::Series, None, "sx", "Breaking Bad", None, None);
    ProviderRefRepo::set(
        &f.store,
        engine_domain::ProviderRef {
            item_id: series,
            provider: Provider::Tmdb,
            external_id: "1396".into(),
            confidence: None,
            fetched_at: NOW,
        },
    )
    .unwrap();
    let season1 = f.item(
        ItemKind::Season,
        Some(series),
        "sx:S1",
        "Season 1",
        Some(Numbers {
            season: Some(1),
            ..Default::default()
        }),
        None,
    );
    let mk = |k: &str, abs: u32| {
        f.item(
            ItemKind::Episode,
            Some(season1),
            k,
            "Episode",
            Some(Numbers {
                season: Some(1),
                episode: Some(abs),
                abs_episode: Some(abs),
                abs_provisional: true,
                ..Default::default()
            }),
            None,
        )
    };
    let (a, b, c) = (mk("a", 2), mk("b", 3), mk("c", 4));
    let m = Arc::new(MockTransport::new().route_error(
        "/tv/1396/episode_groups",
        swiftly_net::ErrorKind::Network { code: -1009 },
    ));
    let job = MetaJob::new(f.env(), Some(client(&m)));
    let _ = tokio::join!(job.run_item(a), job.run_item(b));
    let _ = job.run_item(c).await;
    let calls = seen(&m)
        .iter()
        .filter(|r| r.contains("episode_groups"))
        .count();
    assert_eq!(calls, 1);
    // Nothing was moved while TMDB was unreachable.
    assert_eq!(f.store.abs_state(a).unwrap(), Some(false));
}

// ---- per-library options

#[tokio::test(flavor = "multi_thread")]
async fn library_option_nfo_read_off_leaves_the_nfo_unread() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Der Film (2001)", "Der Film", Some(2001), vec![]);
    fs::write(dir.join("Der Film (2001).nfo"), NFO_MOVIE).unwrap();
    LibraryRepo::set_options(
        &f.store,
        f.lib,
        None,
        None,
        engine_domain::LibraryOptions {
            nfo_read: false,
            ..Default::default()
        },
    )
    .unwrap();
    let job = MetaJob::<NoNet>::new(f.env(), None);
    job.run_item(id).await.unwrap();
    assert_eq!(f.row(id).overview, None, "the NFO plot must not be read");
    assert!(f.store.people(id).unwrap().is_empty());
    // Switched on again, the same file is read.
    LibraryRepo::set_options(&f.store, f.lib, None, None, Default::default()).unwrap();
    job.run_item(id).await.unwrap();
    assert_eq!(f.row(id).overview.as_deref(), Some("Plot & more \u{e9}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn library_language_and_country_decide_what_tmdb_is_asked() {
    let f = Fix::new();
    let (id, _) = f.add_movie("The Matrix (1999)", "The Matrix", Some(1999), vec![]);
    LibraryRepo::set_options(
        &f.store,
        f.lib,
        Some("de".into()),
        Some("AT".into()),
        Default::default(),
    )
    .unwrap();
    let m = tmdb_mock();
    // The server speaks English; this library asks in German (Austria).
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    let reqs = seen(&m);
    assert!(
        reqs.iter().any(|r| r.contains("language=de-AT")),
        "{reqs:?}"
    );
    // Another library without options keeps the server's language.
    let g = Fix::new();
    let (id2, _) = g.add_movie("The Matrix (1999)", "The Matrix", Some(1999), vec![]);
    let m2 = tmdb_mock();
    MetaJob::new(g.env(), Some(client(&m2)))
        .run_item(id2)
        .await
        .unwrap();
    assert!(seen(&m2).iter().all(|r| !r.contains("de-AT")));
    assert!(seen(&m2).iter().any(|r| r.contains("language=en-US")));
}

/// What the wizard or the import stored as the server's language reaches TMDB; a library of its own
/// language keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn a_library_language_reaches_the_first_fetch() {
    let ask = |own: Option<&'static str>| async move {
        let f = Fix::new();
        let (id, _) = f.add_movie("The Matrix (1999)", "The Matrix", Some(1999), vec![]);
        for (k, v) in [("metadata.language", "de"), ("metadata.country", "DE")] {
            engine_domain::SettingRepo::set(&f.store, k, serde_json::json!(v), 1).unwrap();
        }
        let own = own.map(str::to_owned);
        LibraryRepo::set_options(&f.store, f.lib, own, None, Default::default()).unwrap();
        let m = tmdb_mock();
        let job = MetaJob::new(f.env(), Some(client(&m)));
        job.run_item(id).await.unwrap();
        seen(&m)
    };
    let reqs = ask(None).await;
    assert!(
        reqs.iter().any(|r| r.contains("language=de-DE")),
        "{reqs:?}"
    );
    let reqs = ask(Some("fr")).await;
    assert!(reqs.iter().any(|r| r.contains("language=fr")), "{reqs:?}");
    assert!(
        !reqs.iter().any(|r| r.contains("language=de-DE")),
        "{reqs:?}"
    );
}

const MB_RELEASES: &str = r#"{"release-groups":[
{"id":"BBBBBBBB-2222-3333-4444-555555555555","title":"Fresh","primary-type":"Album","first-release-date":"2026-11-01","artist-credit":[{"name":"The Band","artist":{"id":"11111111-2222-3333-4444-555555555555","name":"The Band"}}]},
{"id":"cccccccc-2222-3333-4444-555555555555","title":"Too Old","first-release-date":"2020-01-01","artist-credit":[{"name":"The Band","artist":{"id":"11111111-2222-3333-4444-555555555555"}}]},
{"id":"dddddddd-2222-3333-4444-555555555555","title":"Somebody Else","first-release-date":"2026-11-02","artist-credit":[{"name":"Other","artist":{"id":"99999999-2222-3333-4444-555555555555"}}]},
{"id":"eeeeeeee-2222-3333-4444-555555555555","title":"Year Only","first-release-date":"2026","artist-credit":[{"name":"The Band","artist":{"id":"11111111-2222-3333-4444-555555555555"}}]}
]}"#;

#[tokio::test]
async fn new_releases_are_one_cached_search_for_the_whole_batch() {
    let m = Arc::new(MockTransport::new().route("/ws/2/release-group", 200, MB_RELEASES));
    let svc = crate::musicbrainz::NewReleases::new(
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(&m)), 1000),
    );
    let ids = vec!["11111111-2222-3333-4444-555555555555".to_owned()];
    let found = svc
        .recent_releases(ids.clone(), "2026-08-01".into())
        .await
        .unwrap();
    // Only a full date since the day, only an artist of the batch.
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].title, "Fresh");
    assert_eq!(found[0].mbid, "bbbbbbbb-2222-3333-4444-555555555555");
    assert_eq!(found[0].artist.as_deref(), Some("The Band"));
    assert!(
        found[0]
            .cover_url
            .starts_with("/swiftly/v1/music/cover/release-group/")
    );
    // The same batch and day is answered from the cache.
    svc.recent_releases(ids, "2026-08-01".into()).await.unwrap();
    let urls = seen(&m);
    assert_eq!(urls.len(), 1, "{urls:?}");
    assert!(urls[0].contains("musicbrainz.org") && urls[0].contains("firstreleasedate"));
    // A bad id or date asks nothing.
    assert!(
        svc.recent_releases(vec!["nope".into()], "2026-08-01".into())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        svc.recent_releases(
            vec!["11111111-2222-3333-4444-555555555555".into()],
            "x".into()
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert_eq!(seen(&m).len(), 1);
}

#[tokio::test]
async fn new_releases_survive_a_429_and_a_shorter_reach_is_cut_from_the_cache() {
    let m = Arc::new(MockTransport::new().route("/ws/2/release-group", 200, MB_RELEASES));
    let svc = crate::musicbrainz::NewReleases::new(
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(&m)), 1000),
    );
    let ids = vec!["11111111-2222-3333-4444-555555555555".to_owned()];
    assert_eq!(
        svc.recent_releases(ids.clone(), "2026-08-01".into())
            .await
            .unwrap()
            .len(),
        1
    );
    // Another number of days (a later day) is cut from the same answer, no new question.
    assert!(
        svc.recent_releases(ids.clone(), "2026-12-01".into())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(m.requests().len(), 1);
    // A longer reach than the cached one asks again; MusicBrainz answers 429: that opens a
    // cool-down, the page gets "busy" and MusicBrainz is not asked again meanwhile.
    let limited = Arc::new(MockTransport::new().route("/ws/2/release-group", 429, ""));
    let svc2 = crate::musicbrainz::NewReleases::new(
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(&limited)), 1000),
    );
    for _ in 0..3 {
        assert!(matches!(
            svc2.recent_releases(ids.clone(), "2026-08-01".into()).await,
            Err(engine_domain::EngineError::Busy { .. })
        ));
    }
    assert_eq!(limited.requests().len(), 1);
}

// ---- ListenBrainz sitewide top artists (canned answer, no network)

const LB_TOP: &str = r#"{"payload":{"artists":[
{"artist_mbid":"11111111-2222-3333-4444-555555555555","artist_name":"The Band","listen_count":900},
{"artist_mbid":null,"artist_name":"No Id","listen_count":800},
{"artist_mbids":["AAAAAAAA-2222-3333-4444-555555555555"],"artist_name":"List Form","listen_count":700},
{"artist_mbid":"11111111-2222-3333-4444-555555555555","artist_name":"The Band again","listen_count":600},
{"artist_mbid":"not-an-id","artist_name":"Bad Id","listen_count":500}
],"count":5,"range":"month"}}"#;

#[tokio::test]
async fn top_artists_keep_the_order_drop_the_unusable_and_are_cached_for_a_day() {
    let m = Arc::new(MockTransport::new().route("/1/stats/sitewide/artists", 200, LB_TOP));
    let svc = crate::listenbrainz::TopArtists::new(Shared(Arc::clone(&m)));
    let found = svc.top_artists().await.unwrap();
    let names: Vec<&str> = found.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["The Band", "List Form"], "{found:?}");
    assert_eq!(found[1].mbid, "aaaaaaaa-2222-3333-4444-555555555555");
    assert_eq!(found[0].listen_count, 900);
    svc.top_artists().await.unwrap();
    let urls = seen(&m);
    assert_eq!(urls.len(), 1, "{urls:?}");
    assert!(urls[0].contains("api.listenbrainz.org") && urls[0].contains("Swiftly-Engine/"));
}

#[tokio::test]
async fn top_artists_fail_quietly_and_do_not_hammer_a_broken_service() {
    let m = Arc::new(MockTransport::new().route("/1/stats/sitewide/artists", 503, ""));
    let svc = crate::listenbrainz::TopArtists::new(Shared(Arc::clone(&m)));
    for _ in 0..3 {
        assert!(svc.top_artists().await.is_err());
    }
    assert_eq!(m.requests().len(), 1);
    // Unreadable and empty answers are no answer / an empty row, never a panic.
    assert!(crate::listenbrainz::parse_top_artists(b"nope").is_none());
    assert!(
        crate::listenbrainz::parse_top_artists(br#"{"payload":{"artists":[]}}"#)
            .unwrap()
            .is_empty()
    );
}

// ---- Identify for albums and artists (no network: recorded MusicBrainz answers)

const ID_GROUP: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const ID_REL_FIRST: &str = "1b2d6f6e-0000-4000-8000-000000000001";
const ID_REL_LATER: &str = "1b2d6f6e-0000-4000-8000-000000000002";
const ID_ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";

fn id_group_json() -> String {
    serde_json::json!({
        "id": ID_GROUP, "title": "OK Computer", "first-release-date": "1997-05-21",
        "artist-credit": [{"name": "Radiohead", "artist": {"id": ID_ARTIST, "name": "Radiohead"}}],
        "releases": [
            {"id": ID_REL_LATER, "status": "Official", "date": "2009-01-01"},
            {"id": ID_REL_FIRST, "status": "Official", "date": "1997-05-21"},
            {"id": "1b2d6f6e-0000-4000-8000-000000000003", "status": "Bootleg", "date": "1996-01-01"},
        ]
    })
    .to_string()
}

struct FakeCover;

impl engine_domain::music_requests::CoverSource for FakeCover {
    fn cover(&self, _: bool, _: String, _: u16) -> engine_domain::music_requests::CoverFut<'_> {
        Box::pin(async {
            Ok(Some(engine_domain::music_requests::CoverImage {
                bytes: png_bytes(),
                content_type: "image/png",
            }))
        })
    }
}

fn identity(f: &Fix, m: &Arc<MockTransport>) -> crate::music_identify::MusicIdentity<Shared> {
    crate::music_identify::MusicIdentity::new(
        f.env(),
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(m)), 1000),
        Some(Arc::new(FakeCover)),
    )
}

#[tokio::test]
async fn a_library_album_without_a_cover_gets_the_one_of_its_release_group() {
    use std::sync::atomic::{AtomicI64, Ordering};
    let (f, _, album) = music_fix();
    let m = Arc::new(MockTransport::new());
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut env = f.env();
    let c = Arc::clone(&clock);
    env.clock = Arc::new(move || c.load(Ordering::SeqCst));
    let job = crate::music_identify::MusicIdentity::new(
        env,
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(&m)), 1000),
        Some(Arc::new(FakeCover)),
    );
    let later = || clock.fetch_add(3600 * 1000, Ordering::SeqCst);
    let covers = || ImageRepo::list(&f.store, ImageOwner::Item, album).unwrap();
    for _ in 0..3 {
        assert_eq!(job.fill_covers(5).await.unwrap(), 0, "no id, no guess");
        later();
    }
    crate::music_identify::MusicIdentity::new(
        f.env(),
        crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(&m)), 1000),
        None,
    )
    .pin(album, Provider::MusicBrainzReleaseGroup, ID_GROUP)
    .unwrap();
    assert_eq!(job.fill_covers(5).await.unwrap(), 0, "a scan may still run");
    later();
    assert_eq!(job.fill_covers(5).await.unwrap(), 1);
    let got = covers();
    assert_eq!((got.len(), got[0].source.as_str()), (1, "archive"));
    // One that is there stays.
    let mut mine = got[0].clone();
    mine.source = "local".into();
    mine.path = "/music/folder.jpg".into();
    ImageRepo::set(&f.store, mine.clone()).unwrap();
    for _ in 0..3 {
        later();
        assert_eq!(job.fill_covers(5).await.unwrap(), 0);
    }
    assert_eq!(covers()[0].path, mine.path);
}

#[tokio::test]
async fn an_artist_of_the_library_is_read_before_somebody_opens_the_page_and_only_once() {
    use engine_domain::music_requests::MusicCatalog;
    let (f, artist, _) = music_fix();
    identity(&f, &Arc::new(MockTransport::new()))
        .pin(artist, Provider::MusicBrainzArtist, ID_ARTIST)
        .unwrap();
    let albums = |m: &Arc<MockTransport>| {
        crate::MusicSearch::new(crate::musicbrainz::MusicBrainzClient::with_rate(
            Shared(Arc::clone(m)),
            1000,
        ))
        .with_shelf(f.dir.path().join("discographies"))
    };
    let warmer = |m: &Arc<MockTransport>| {
        let songs =
            crate::Songs::with_rate(Shared(Arc::clone(m)), f.dir.path().join("songs"), 1000);
        crate::ArtistWarmer::new(f.env(), albums(m), songs)
    };
    let who = serde_json::json!({"id": ID_ARTIST, "name": "The Band"}).to_string();
    let none = r#"{"release-group-count":0,"release-groups":[],"releases":[],"recordings":[]}"#;
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/artist/{ID_ARTIST}"), 200, &who)
            .route("/ws/2/release-group", 200, none)
            .route("/ws/2/release", 200, none)
            .route("/ws/2/recording", 200, none),
    );
    assert_eq!(warmer(&m).run_pass(5, &|| false).await.unwrap(), 0);
    assert!(m.requests().is_empty(), "not while somebody plays");
    assert_eq!(warmer(&m).run_pass(5, &|| true).await.unwrap(), 1);
    // After a restart the page is there and nothing is read twice.
    let down = Arc::new(MockTransport::new());
    let page = albums(&down).artist_so_far(ID_ARTIST).await.unwrap();
    assert!(page.unwrap().whole);
    assert!(down.requests().is_empty());
    warmer(&m).run_pass(5, &|| true).await.unwrap();
    let asked = m.requests();
    let of = |path: &str| asked.iter().filter(|r| r.url.path() == path).count();
    assert_eq!(of(&format!("/ws/2/artist/{ID_ARTIST}")), 1);
}

#[tokio::test]
async fn an_identified_album_is_pinned_and_a_rescan_and_the_name_job_leave_it() {
    let (f, _, album) = music_fix();
    let m = Arc::new(
        MockTransport::new()
            .route(
                &format!("/ws/2/release-group/{ID_GROUP}"),
                200,
                &id_group_json(),
            )
            .route("/ws/2/release", 200, MB_RELEASE),
    );
    identity(&f, &m)
        .apply_album(album, Some(&ID_GROUP.to_uppercase()), None)
        .await
        .unwrap();
    let check = |f: &Fix| {
        let row = f.row(album);
        let id = |p: Provider| {
            row.provider_ids
                .iter()
                .find(|(q, _)| *q == p)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(
            id(Provider::MusicBrainzReleaseGroup).as_deref(),
            Some(ID_GROUP)
        );
        assert_eq!(
            id(Provider::MusicBrainzAlbum).as_deref(),
            Some(ID_REL_FIRST),
            "the earliest official release"
        );
        assert_eq!(
            id(Provider::MusicBrainzAlbumArtist).as_deref(),
            Some(ID_ARTIST)
        );
        assert_eq!((row.title.as_str(), row.year), ("OK Computer", Some(1997)));
        assert!(row.locked_fields.iter().any(|x| x == "title"));
    };
    check(&f);
    let imgs = ImageRepo::list(&f.store, ImageOwner::Item, album).unwrap();
    let cover = imgs.iter().find(|i| i.kind == "primary").unwrap();
    assert_eq!(
        cover.source, "user",
        "a chosen picture stays through refreshes"
    );
    // The cache was emptied: the chosen cover comes back too.
    fs::remove_dir_all(f.dir.path().join("cache")).unwrap();
    assert_eq!(identity(&f, &m).restore_covers(5).await.unwrap(), 1);
    assert!(Path::new(&cover.path).is_file());
    // A rescan reads the old names and a different tag id again: nothing is taken back.
    f.store
        .upsert_batch(vec![ItemUpsert {
            library: f.store.by_id(album).unwrap().unwrap().library_id,
            kind: ItemKind::Album,
            parent: None,
            existing: Some(album),
            logical_key: "Big Record-lk".into(),
            content_key: "Big Record-ck".into(),
            title: "Big Record".into(),
            original_title: None,
            sort_title: "big record".into(),
            year: Some(2001),
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![(
                Provider::MusicBrainzReleaseGroup,
                "ffffffff-0000-4000-8000-000000000000".into(),
            )],
            files: vec![],
        }])
        .unwrap();
    check(&f);
    // The name lookup job never replaces a match by hand.
    let job = mb_job(&f, &m);
    job.run_pass(10, &|| true).await.unwrap();
    check(&f);
}

#[tokio::test]
async fn an_unknown_id_changes_nothing_and_an_artist_is_pinned_by_name_and_id() {
    let (f, artist, album) = music_fix();
    let m = Arc::new(
        MockTransport::new()
            .route(&format!("/ws/2/release-group/{ID_GROUP}"), 404, "{}")
            .route(
                &format!("/ws/2/artist/{ID_ARTIST}"),
                200,
                &serde_json::json!({"id": ID_ARTIST, "name": "Radiohead"}).to_string(),
            ),
    );
    let ident = identity(&f, &m);
    let e = ident
        .apply_album(album, Some(ID_GROUP), None)
        .await
        .unwrap_err();
    assert!(
        matches!(e, engine_domain::EngineError::Invalid { .. }),
        "{e:?}"
    );
    let row = f.row(album);
    assert_eq!(row.title, "Big Record");
    assert!(row.locked_fields.is_empty());
    // An artist id on an album (wrong kind) is refused before any request.
    let before = m.requests().len();
    assert!(ident.apply_artist(album, ID_ARTIST).await.is_err());
    assert_eq!(m.requests().len(), before);
    ident.apply_artist(artist, ID_ARTIST).await.unwrap();
    let row = f.row(artist);
    assert_eq!(row.title, "Radiohead");
    assert!(
        row.provider_ids
            .contains(&(Provider::MusicBrainzArtist, ID_ARTIST.to_owned()))
    );
}

#[tokio::test]
async fn the_identify_search_asks_for_the_title_and_the_artist() {
    let (f, _, _) = music_fix();
    let body = serde_json::json!({"release-groups": [
        {"id": ID_GROUP, "title": "OK Computer", "first-release-date": "1997-05-21",
         "artist-credit": [{"name": "Radiohead", "artist": {"id": ID_ARTIST, "name": "Radiohead"}}]}
    ]})
    .to_string();
    let m = Arc::new(MockTransport::new().route("/ws/2/release-group", 200, &body));
    let hits = identity(&f, &m)
        .search_albums("OK Computer", Some("Radiohead"))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].mbid.as_str(), hits[0].year),
        (ID_GROUP, Some(1997))
    );
    let q = m.requests()[0].url.query().unwrap_or_default().to_owned();
    assert!(
        q.contains("OK+Computer") || q.contains("OK%20Computer"),
        "{q}"
    );
    assert!(q.contains("Radiohead"), "{q}");
    assert_eq!(m.requests().len(), 1, "a hit needs no second ask");
}

/// MusicBrainz moves albums while it is read and can name one twice: here it comes once, in its first place.
#[tokio::test]
async fn an_album_is_never_named_twice_in_a_search() {
    let (f, _, _) = music_fix();
    const LIVE: &str = "f5093c06-23e3-404f-aeaa-40f72885ee3a";
    let body = serde_json::json!({"release-groups": [
        {"id": ID_GROUP, "title": "OK Computer"},
        {"id": LIVE, "title": "OK Computer Live"},
        {"id": ID_GROUP.to_uppercase(), "title": "OK Computer"}
    ]})
    .to_string();
    let m = Arc::new(MockTransport::new().route("/ws/2/release-group", 200, &body));
    let hits = identity(&f, &m)
        .search_albums("OK Computer", Some("Radiohead"))
        .await
        .unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.mbid.as_str()).collect();
    assert_eq!(ids, [ID_GROUP, LIVE]);
}

#[tokio::test]
async fn the_same_identify_search_twice_asks_musicbrainz_once() {
    let (f, _, _) = music_fix();
    let body = serde_json::json!({"release-groups": [
        {"id": ID_GROUP, "title": "OK Computer", "first-release-date": "1997-05-21"}
    ]})
    .to_string();
    let m = Arc::new(MockTransport::new().route("/ws/2/release-group", 200, &body));
    let id = identity(&f, &m);
    for _ in 0..12 {
        let hits = id.search_albums("OK Computer", None).await.unwrap();
        assert_eq!(hits.len(), 1);
    }
    // Case and spaces around the text do not make a new question.
    id.search_albums("  ok computer ", None).await.unwrap();
    assert_eq!(m.requests().len(), 1);
}

#[tokio::test]
async fn a_short_musicbrainz_throttle_is_waited_out_once_a_long_one_is_not() {
    let (f, _, _) = music_fix();
    let short = Arc::new(MockTransport::new().route_response(
        "/ws/2/artist",
        HttpResponse::new(503, b"{}".to_vec()).with_header("retry-after", "1"),
    ));
    let r = identity(&f, &short).search_artists("Radiohead").await;
    assert!(
        matches!(r, Err(engine_domain::EngineError::Busy { .. })),
        "{r:?}"
    );
    assert_eq!(short.requests().len(), 2, "one quiet second try");
    let long = Arc::new(MockTransport::new().route_response(
        "/ws/2/artist",
        HttpResponse::new(503, b"{}".to_vec()).with_header("retry-after", "60"),
    ));
    let r = identity(&f, &long).search_artists("Radiohead").await;
    assert!(
        matches!(r, Err(engine_domain::EngineError::Busy { .. })),
        "{r:?}"
    );
    assert_eq!(long.requests().len(), 1);
}

// ---- picture and text of library artists (never the real hosts: canned answers) ----

mod artist_profile_tests {
    use super::*;
    use crate::artist_profile::{ArtistProfileJob, parse_credit, parse_summary};
    use engine_domain::artist_profile::{ArtistProfileState, profile_key};
    use swiftly_net::ErrorKind;

    const MBID: &str = "11111111-2222-3333-4444-555555555555";
    const RELS: &str = r#"{"relations":[
        {"type":"wikidata","url":{"resource":"https://www.wikidata.org/wiki/Q42"}}]}"#;
    const ENTITY: &str = r#"{"entities":{"Q42":{
        "claims":{"P18":[{"rank":"normal","mainsnak":{"datavalue":{"value":"Band live.jpg"}}}]},
        "sitelinks":{"dewiki":{"title":"Die Band"},"enwiki":{"title":"The Band"}}}}}"#;
    const ENTITY_EN_ONLY: &str = r#"{"entities":{"Q42":{
        "claims":{"P18":[{"rank":"normal","mainsnak":{"datavalue":{"value":"Band live.jpg"}}}]},
        "sitelinks":{"enwiki":{"title":"The Band"}}}}}"#;
    const INFO: &str = r#"{"query":{"pages":[{"imageinfo":[{"extmetadata":{
        "Artist":{"value":"<a href=\"//x\">Jane &amp; Doe</a>"},
        "LicenseShortName":{"value":"CC BY-SA 4.0"}}}]}]}}"#;
    const INFO_NO_LICENSE: &str =
        r#"{"query":{"pages":[{"imageinfo":[{"extmetadata":{"Artist":{"value":"Jane"}}}]}]}}"#;
    const SUMMARY_DE: &str =
        r#"{"type":"standard","extract":"Die Band ist eine Gruppe aus Hamburg, gegruendet 1990."}"#;
    const SUMMARY_EN: &str =
        r#"{"type":"standard","extract":"The Band is a group from Hamburg, formed in 1990."}"#;

    fn job(f: &Fix, m: &Arc<MockTransport>) -> ArtistProfileJob<Shared> {
        ArtistProfileJob::new(
            f.env(),
            crate::musicbrainz::MusicBrainzClient::with_rate(Shared(Arc::clone(m)), 1000),
            Shared(Arc::clone(m)),
        )
    }

    fn png_resp() -> HttpResponse {
        HttpResponse::new(200, png_bytes())
    }

    fn canned(entity: &str, info: &str) -> Arc<MockTransport> {
        Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{MBID}"), 200, RELS)
                .route("/wiki/Special:EntityData/Q42.json", 200, entity)
                .route("/w/api.php", 200, info)
                .route_response("/wiki/Special:FilePath/Band%20live.jpg", png_resp())
                .route("/api/rest_v1/page/summary/Die_Band", 200, SUMMARY_DE)
                .route("/api/rest_v1/page/summary/The_Band", 200, SUMMARY_EN),
        )
    }

    fn with_mbid() -> (Fix, Id) {
        let (f, artist, _album) = music_fix();
        f.store
            .set_if_unsure(engine_domain::ProviderRef {
                item_id: artist,
                provider: Provider::MusicBrainzArtist,
                external_id: MBID.into(),
                confidence: Some(1.0),
                fetched_at: NOW,
            })
            .unwrap();
        (f, artist)
    }

    fn state(f: &Fix, id: Id) -> Option<ArtistProfileState> {
        SettingRepo::get(&f.store, &profile_key(id))
            .unwrap()
            .map(|v| serde_json::from_value(v).unwrap())
    }

    fn primary(f: &Fix, id: Id) -> Option<engine_domain::ImageRow> {
        ImageRepo::list(&f.store, ImageOwner::Item, id)
            .unwrap()
            .into_iter()
            .find(|i| i.kind == "primary")
    }

    async fn pass(j: &ArtistProfileJob<Shared>, lang: &str) -> crate::artist_profile::ProfilePass {
        j.run_pass(10, lang, &|| true).await.unwrap()
    }

    #[tokio::test]
    async fn a_picture_and_a_text_are_filled_with_their_credit_and_then_left_alone() {
        let (f, artist) = with_mbid();
        let m = canned(ENTITY, INFO);
        let j = job(&f, &m);
        let p = pass(&j, "de").await;
        assert_eq!((p.looked, p.pictures, p.overviews), (1, 1, 1));
        let row = f.row(artist);
        assert_eq!(
            row.overview.as_deref(),
            Some("Die Band ist eine Gruppe aus Hamburg, gegruendet 1990.")
        );
        let img = primary(&f, artist).unwrap();
        assert_eq!(img.source, "wikimedia");
        assert!(std::path::Path::new(&img.path).is_file());
        let st = state(&f, artist).unwrap();
        let pic = st.picture.unwrap();
        assert_eq!(pic.author.as_deref(), Some("Jane & Doe"));
        assert_eq!(pic.license, "CC BY-SA 4.0");
        assert_eq!(
            pic.source_url,
            "https://commons.wikimedia.org/wiki/File:Band_live.jpg"
        );
        assert_eq!(pic.tag, img.tag);
        let ov = st.overview.unwrap();
        assert_eq!(ov.url, "https://de.wikipedia.org/wiki/Die_Band");
        assert_eq!(
            (ov.name.as_str(), ov.license.as_str()),
            ("Wikipedia", "CC BY-SA 4.0")
        );
        let urls: Vec<String> = m.requests().iter().map(|r| r.url.to_string()).collect();
        assert!(
            urls.iter()
                .any(|u| u.contains("action=query") && u.contains("extmetadata"))
        );
        assert!(
            urls.iter()
                .any(|u| u.starts_with("https://de.wikipedia.org/"))
        );
        // Filled once: the next pass does not even look.
        let before = m.requests().len();
        let p = pass(&j, "de").await;
        assert_eq!(p.looked, 0);
        assert_eq!(m.requests().len(), before);
    }

    #[tokio::test]
    async fn a_lost_picture_comes_back_from_its_credit_without_musicbrainz() {
        let (f, artist) = with_mbid();
        pass(&job(&f, &canned(ENTITY, INFO)), "de").await;
        let before = primary(&f, artist).unwrap();
        std::fs::remove_dir_all(f.dir.path().join("cache")).unwrap();
        let m = canned(ENTITY, INFO);
        let j = job(&f, &m);
        assert_eq!(j.restore_pictures(5).await.unwrap(), 1);
        assert_eq!(primary(&f, artist).unwrap().path, before.path);
        assert!(std::path::Path::new(&before.path).is_file());
        assert!(
            m.requests()
                .iter()
                .all(|r| r.url.host_str() == Some("commons.wikimedia.org"))
        );
        assert_eq!(j.restore_pictures(5).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_language_without_an_article_falls_back_to_english() {
        let (f, artist) = with_mbid();
        let m = canned(ENTITY_EN_ONLY, INFO);
        let p = pass(&job(&f, &m), "de").await;
        assert_eq!(p.overviews, 1);
        assert!(f.row(artist).overview.unwrap().starts_with("The Band is"));
        assert_eq!(
            state(&f, artist).unwrap().overview.unwrap().url,
            "https://en.wikipedia.org/wiki/The_Band"
        );
    }

    #[tokio::test]
    async fn a_local_picture_and_a_locked_text_are_never_touched() {
        let (f, artist) = with_mbid();
        let local = f.dir.path().join("artist.png");
        fs::write(&local, png_bytes()).unwrap();
        ImageRepo::set(
            &f.store,
            engine_domain::ImageRow {
                id: Id::from_bytes([9; 16]),
                owner: ImageOwner::Item,
                owner_id: artist,
                kind: "primary".into(),
                idx: 0,
                source: "local".into(),
                path: local.to_string_lossy().into_owned(),
                width: Some(20),
                height: Some(30),
                blurhash: None,
                dominant_rgb: None,
                tag: "own".into(),
                fetched_at: 1,
            },
        )
        .unwrap();
        f.store
            .set_locked_fields(artist, vec!["overview".into()])
            .unwrap();
        let m = canned(ENTITY, INFO);
        let p = pass(&job(&f, &m), "de").await;
        assert_eq!(p.looked, 0);
        assert!(m.requests().is_empty(), "nothing was asked");
        assert_eq!(primary(&f, artist).unwrap().source, "local");
        assert_eq!(f.row(artist).overview, None);
    }

    #[tokio::test]
    async fn a_text_of_its_own_stays_and_only_the_picture_is_filled() {
        let (f, artist) = with_mbid();
        f.store
            .apply_meta(
                artist,
                MetaPatch {
                    overview: Some("From my NFO.".into()),
                    ..MetaPatch::default()
                },
                NOW,
            )
            .unwrap();
        let m = canned(ENTITY, INFO);
        let p = pass(&job(&f, &m), "de").await;
        assert_eq!((p.pictures, p.overviews), (1, 0));
        assert_eq!(f.row(artist).overview.as_deref(), Some("From my NFO."));
        assert!(
            !m.requests()
                .iter()
                .any(|r| r.url.host_str() == Some("de.wikipedia.org"))
        );
        assert!(state(&f, artist).unwrap().overview.is_none());
    }

    #[tokio::test]
    async fn a_redirect_to_a_foreign_host_is_refused_and_nothing_is_stored() {
        let (f, artist) = with_mbid();
        let mut r = HttpResponse::new(302, "");
        r.headers
            .push(("Location".into(), "https://evil.example/a.png".into()));
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{MBID}"), 200, RELS)
                .route("/wiki/Special:EntityData/Q42.json", 200, ENTITY_EN_ONLY)
                .route("/w/api.php", 200, INFO)
                .route_response("/wiki/Special:FilePath/Band%20live.jpg", r),
        );
        let p = pass(&job(&f, &m), "en").await;
        assert_eq!(p.pictures, 0);
        assert!(primary(&f, artist).is_none());
        assert!(
            !m.requests()
                .iter()
                .any(|r| r.url.host_str() == Some("evil.example")),
            "the foreign host was never asked"
        );
    }

    #[tokio::test]
    async fn a_picture_without_a_licence_name_is_not_used() {
        let (f, artist) = with_mbid();
        let m = canned(ENTITY, INFO_NO_LICENSE);
        let p = pass(&job(&f, &m), "de").await;
        assert_eq!((p.pictures, p.overviews), (0, 1));
        assert!(primary(&f, artist).is_none());
    }

    #[tokio::test]
    async fn a_network_failure_is_not_remembered_and_a_find_of_nothing_is_for_a_day() {
        let (f, artist) = with_mbid();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{MBID}"), 200, RELS)
                .route_error(
                    "/wiki/Special:EntityData/Q42.json",
                    ErrorKind::Transport(swiftly_net::TransportReason::NoHttpResponse),
                ),
        );
        let p = pass(&job(&f, &m), "de").await;
        assert_eq!((p.looked, p.pictures, p.overviews), (1, 0, 0));
        assert!(state(&f, artist).is_none(), "nothing remembered");
        // An artist MusicBrainz has no links for: remembered, not asked again at once.
        let m = Arc::new(MockTransport::new().route(
            &format!("/ws/2/artist/{MBID}"),
            200,
            r#"{"relations":[]}"#,
        ));
        let j = job(&f, &m);
        assert_eq!(pass(&j, "de").await.looked, 1);
        assert_eq!(pass(&j, "de").await.looked, 0);
        assert_eq!(m.requests().len(), 1);
    }

    /// Three artists whose picture always comes back over the cap used to count as network
    /// failures, stayed first in the list and stopped every pass: the fourth never got a turn.
    #[tokio::test]
    async fn artists_with_an_always_failing_picture_do_not_block_the_others() {
        let (f, first) = with_mbid();
        let lib = f.row(first).library_id;
        // An artist is listed only with an album below it (as in `music_fix`).
        let up = |kind, title: &str, parent| ItemUpsert {
            library: lib,
            kind,
            parent,
            existing: None,
            logical_key: format!("{title}-lk"),
            content_key: format!("{title}-ck"),
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        };
        let mut batch = Vec::new();
        for (n, t) in ["a1", "a2", "a3", "z4"].into_iter().enumerate() {
            batch.push(up(ItemKind::Artist, t, None));
            batch.push(up(
                ItemKind::Album,
                &format!("{t}-album"),
                Some(ParentRef::InBatch(n * 2)),
            ));
        }
        let ids: Vec<Id> = f
            .store
            .upsert_batch(batch)
            .unwrap()
            .into_iter()
            .step_by(2)
            .collect();
        let mbid = |n: usize| format!("11111111-2222-3333-4444-5555555555{n:02}");
        // The artist `with_mbid` made has nothing to find.
        let mut m =
            MockTransport::new().route(&format!("/ws/2/artist/{MBID}"), 200, r#"{"relations":[]}"#);
        for (n, id) in ids.iter().enumerate() {
            f.store
                .set_if_unsure(engine_domain::ProviderRef {
                    item_id: *id,
                    provider: Provider::MusicBrainzArtist,
                    external_id: mbid(n + 1),
                    confidence: Some(1.0),
                    fetched_at: NOW,
                })
                .unwrap();
            let file = if n == 3 { "Fine.jpg" } else { "Big.jpg" };
            m = m.route(
                &format!("/ws/2/artist/{}", mbid(n + 1)),
                200,
                &format!(
                    r#"{{"relations":[{{"type":"image","url":{{"resource":"https://commons.wikimedia.org/wiki/File:{file}"}}}}]}}"#
                ),
            );
        }
        let m = Arc::new(
            m.route("/w/api.php", 200, INFO)
                .route_response(
                    "/wiki/Special:FilePath/Big.jpg",
                    HttpResponse::new(200, vec![0u8; 2 * 1024 * 1024 + 1]),
                )
                .route_response("/wiki/Special:FilePath/Fine.jpg", png_resp()),
        );
        let j = job(&f, &m);
        pass(&j, "de").await;
        pass(&j, "de").await;
        assert!(
            primary(&f, ids[3]).is_some(),
            "the fourth artist got its picture"
        );
        assert!(primary(&f, ids[0]).is_none());
        assert!(
            state(&f, ids[0]).is_some(),
            "an oversized picture is remembered"
        );
    }

    /// Unreadable JSON and a 4xx come again every time (remembered); a 503 and a 429 may pass
    /// (not remembered).
    #[tokio::test]
    async fn only_answers_that_may_pass_are_left_unremembered() {
        for (status, body, remembered) in [
            (200u16, "not json", true),
            (403, "", true),
            (503, "", false),
            (429, "", false),
        ] {
            let (f, artist) = with_mbid();
            let m = Arc::new(
                MockTransport::new()
                    .route(&format!("/ws/2/artist/{MBID}"), 200, RELS)
                    .route("/wiki/Special:EntityData/Q42.json", status, body),
            );
            pass(&job(&f, &m), "de").await;
            assert_eq!(state(&f, artist).is_some(), remembered, "status {status}");
        }
    }

    const FOUND: &str = r#"{"query":{"search":[{"title":"Q42"}]}}"#;

    fn put_state(f: &Fix, id: Id, change: impl Fn(&mut ArtistProfileState)) {
        let mut st = state(f, id).unwrap();
        change(&mut st);
        SettingRepo::set(
            &f.store,
            &profile_key(id),
            serde_json::to_value(st).unwrap(),
            NOW,
        )
        .unwrap();
    }

    fn other_png() -> HttpResponse {
        let mut b = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(9, 7)
            .write_to(&mut b, image::ImageFormat::Png)
            .unwrap();
        HttpResponse::new(200, b.into_inner())
    }

    /// Wikidata names another picture by now.
    fn newer() -> MockTransport {
        MockTransport::new()
            .route("/w/api.php", 200, FOUND)
            .route(
                "/w/api.php",
                200,
                r#"{"claims":{"P18":[{"rank":"normal","mainsnak":{"datavalue":{"value":"Band 2026.jpg"}}}]}}"#,
            )
            .route("/w/api.php", 200, INFO)
    }

    async fn renewed(j: &ArtistProfileJob<Shared>) -> u32 {
        pass(j, "de").await;
        j.renew_pictures(10, &|| true).await.unwrap()
    }

    #[tokio::test]
    async fn an_old_picture_stays_until_the_newer_one_is_there() {
        let (f, artist) = with_mbid();
        pass(&job(&f, &canned(ENTITY, INFO)), "de").await;
        let old = primary(&f, artist).unwrap();
        // A picture that was just looked for is left alone for a month.
        let m = Arc::new(newer());
        assert_eq!(renewed(&job(&f, &m)).await, 0);
        assert!(m.requests().is_empty());
        // A server from before: nobody ever looked.
        put_state(&f, artist, |st| {
            st.picture_at = 0;
            st.wikidata = None;
        });
        let down = Arc::new(newer().route("/wiki/Special:FilePath/Band%202026.jpg", 503, ""));
        assert_eq!(renewed(&job(&f, &down)).await, 0);
        assert_eq!(primary(&f, artist).unwrap().tag, old.tag);
        assert!(std::path::Path::new(&old.path).is_file());
        put_state(&f, artist, |st| {
            st.picture_at = 0;
            st.wikidata = None;
        });
        let m =
            Arc::new(newer().route_response("/wiki/Special:FilePath/Band%202026.jpg", other_png()));
        assert_eq!(renewed(&job(&f, &m)).await, 1);
        let new = primary(&f, artist).unwrap();
        assert_ne!(new.tag, old.tag);
        assert!(std::path::Path::new(&new.path).is_file());
        assert!(!std::path::Path::new(&old.path).exists());
        let st = state(&f, artist).unwrap();
        assert_eq!(st.picture.as_ref().unwrap().tag, new.tag);
        assert!(
            st.picture
                .unwrap()
                .source_url
                .ends_with("File:Band_2026.jpg")
        );
        let n = m.requests().len();
        assert_eq!(renewed(&job(&f, &m)).await, 0);
        assert_eq!(m.requests().len(), n, "looked at again in a month only");
    }

    const DAY: i64 = 24 * 3600 * 1000;

    /// So many artists with a filled picture, `Q1` looked at the longest ago; all of them are due.
    async fn due(n: usize) -> (Fix, Vec<Id>) {
        let (f, first) = with_mbid();
        let library = f.row(first).library_id;
        // Only an artist with an album is looked at.
        let up = |kind, title: String, parent| ItemUpsert {
            library,
            kind,
            parent,
            existing: None,
            logical_key: format!("{title}-lk"),
            content_key: format!("{title}-ck"),
            sort_title: title.to_lowercase(),
            title,
            original_title: None,
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        };
        let mut all = vec![first];
        for i in 1..n {
            let two = vec![
                up(ItemKind::Artist, format!("More {i}"), None),
                up(
                    ItemKind::Album,
                    format!("Record {i}"),
                    Some(ParentRef::InBatch(0)),
                ),
            ];
            all.push(f.store.upsert_batch(two).unwrap()[0]);
        }
        for (i, id) in all.iter().enumerate().skip(1) {
            f.store
                .set_if_unsure(engine_domain::ProviderRef {
                    item_id: *id,
                    provider: Provider::MusicBrainzArtist,
                    external_id: format!("11111111-2222-3333-4444-{i:012}"),
                    confidence: Some(1.0),
                    fetched_at: NOW,
                })
                .unwrap();
        }
        let mut m = MockTransport::new()
            .route("/wiki/Special:EntityData/Q42.json", 200, ENTITY)
            .route("/w/api.php", 200, INFO)
            .route_response("/wiki/Special:FilePath/Band%20live.jpg", png_resp())
            .route("/api/rest_v1/page/summary/Die_Band", 200, SUMMARY_DE)
            .route(&format!("/ws/2/artist/{MBID}"), 200, RELS);
        for i in 1..n {
            m = m.route(
                &format!("/ws/2/artist/11111111-2222-3333-4444-{i:012}"),
                200,
                RELS,
            );
        }
        pass(&job(&f, &Arc::new(m)), "de").await;
        for (i, id) in all.iter().enumerate() {
            assert!(primary(&f, *id).is_some());
            put_state(&f, *id, |st| {
                st.picture_at = 1 + i as i64;
                st.wikidata = Some(format!("Q{}", i + 1));
            });
        }
        (f, all)
    }

    /// Whom Wikidata was asked about, each once.
    fn asked(m: &MockTransport) -> Vec<String> {
        let mut all: Vec<String> = m
            .requests()
            .iter()
            .filter_map(|r| {
                let mut q = r.url.query_pairs();
                q.find(|(k, _)| k == "entity").map(|(_, v)| v.into_owned())
            })
            .collect();
        all.dedup();
        all
    }

    const SAME: &str = r#"{"claims":{"P18":[{"rank":"normal","mainsnak":{"datavalue":{"value":"Band live.jpg"}}}]}}"#;

    #[tokio::test]
    async fn an_artist_whose_picture_fails_does_not_hold_up_the_others() {
        let (f, all) = due(2).await;
        let old = primary(&f, all[0]).unwrap();
        let down = Arc::new(MockTransport::new().route("/w/api.php", 503, ""));
        job(&f, &down).renew_pictures(1, &|| true).await.unwrap();
        assert_eq!(asked(&down), ["Q1"]);
        assert_eq!(primary(&f, all[0]).unwrap().tag, old.tag);
        // The next round is for the next one, and then nobody is left for today.
        let up = Arc::new(MockTransport::new().route("/w/api.php", 200, SAME));
        for _ in 0..2 {
            job(&f, &up).renew_pictures(1, &|| true).await.unwrap();
        }
        assert_eq!(asked(&up), ["Q2"]);
        // In a day the first one gets another try, not in a month.
        put_state(&f, all[0], |st| st.picture_at -= DAY);
        job(&f, &up).renew_pictures(1, &|| true).await.unwrap();
        assert_eq!(asked(&up), ["Q2", "Q1"]);
    }

    #[tokio::test]
    async fn a_round_of_pictures_goes_on_after_a_failure_and_stops_after_three() {
        let (f, _) = due(5).await;
        let down = Arc::new(MockTransport::new().route("/w/api.php", 503, ""));
        job(&f, &down).renew_pictures(10, &|| true).await.unwrap();
        assert_eq!(asked(&down), ["Q1", "Q2", "Q3"]);
    }

    #[tokio::test]
    async fn a_picture_of_the_owner_is_never_replaced() {
        let (f, artist) = with_mbid();
        pass(&job(&f, &canned(ENTITY, INFO)), "de").await;
        put_state(&f, artist, |st| st.picture_at = 0);
        let mut own = primary(&f, artist).unwrap();
        own.source = "local".into();
        ImageRepo::set(&f.store, own).unwrap();
        let m = Arc::new(newer());
        assert_eq!(renewed(&job(&f, &m)).await, 0);
        assert!(m.requests().is_empty());
    }

    #[tokio::test]
    async fn an_artist_musicbrainz_gives_no_address_for_is_found_by_wikidata() {
        let (f, artist) = with_mbid();
        let m = Arc::new(
            MockTransport::new()
                .route(&format!("/ws/2/artist/{MBID}"), 503, "")
                .route("/w/api.php", 200, FOUND)
                .route("/w/api.php", 200, INFO)
                .route("/wiki/Special:EntityData/Q42.json", 200, ENTITY)
                .route_response("/wiki/Special:FilePath/Band%20live.jpg", png_resp())
                .route("/api/rest_v1/page/summary/Die_Band", 200, SUMMARY_DE),
        );
        let p = pass(&job(&f, &m), "de").await;
        assert_eq!((p.pictures, p.overviews), (1, 1));
        assert!(primary(&f, artist).is_some());
    }

    #[tokio::test]
    async fn an_artist_without_a_musicbrainz_id_is_skipped() {
        let (f, _artist, _album) = music_fix();
        let m = canned(ENTITY, INFO);
        assert_eq!(pass(&job(&f, &m), "de").await.looked, 0);
        assert!(m.requests().is_empty());
    }

    #[test]
    fn credits_and_summaries_are_read_from_canned_answers() {
        let v: serde_json::Value = serde_json::from_str(INFO).unwrap();
        let c = parse_credit(&v, "Band live.jpg", "t").unwrap();
        assert_eq!(c.author.as_deref(), Some("Jane & Doe"));
        let v: serde_json::Value = serde_json::from_str(INFO_NO_LICENSE).unwrap();
        assert!(parse_credit(&v, "x.jpg", "t").is_none());
        let s = |t: &str| parse_summary(&serde_json::from_str(t).unwrap());
        assert!(s(SUMMARY_EN).is_some());
        assert!(
            s(r#"{"type":"disambiguation","extract":"The Band may refer to many things."}"#)
                .is_none()
        );
        assert!(s(r#"{"type":"standard","extract":"Hi"}"#).is_none());
        let long = format!(
            r#"{{"type":"standard","extract":"{}"}}"#,
            "Sentence one. ".repeat(400)
        );
        let t = s(&long).unwrap();
        assert!(t.chars().count() <= 3000 && t.ends_with('.'));
    }

    #[test]
    fn only_the_allowed_languages_have_a_wikipedia_host() {
        use crate::artist_pictures::{profile_host_allowed, profile_lang};
        use swiftly_net::Url;
        let ok = |u: &str| profile_host_allowed(&Url::parse(u).unwrap());
        assert!(ok("https://de.wikipedia.org/api/rest_v1/page/summary/X"));
        assert!(ok("https://upload.wikimedia.org/a.jpg"));
        for bad in [
            "http://de.wikipedia.org/x",
            "https://xx.wikipedia.org/x",
            "https://de.wikipedia.org:8443/x",
            "https://de.wikipedia.org.evil.example/x",
            "https://evil.example/de.wikipedia.org",
        ] {
            assert!(!ok(bad), "{bad}");
        }
        assert_eq!(profile_lang("de-DE"), "de");
        assert_eq!(profile_lang("pt_BR"), "pt");
        assert_eq!(profile_lang("tlh"), "en");
        assert_eq!(profile_lang(""), "en");
    }
}

#[test]
fn the_studio_of_a_series_is_its_network() {
    let v = serde_json::json!({
        "name": "Show",
        "networks": [{"name": "HBO"}],
        "production_companies": [{"name": "Company"}],
    });
    let studios = |v: &serde_json::Value| parse_details(Kind::Tv, v, "US").patch.studios;
    assert_eq!(studios(&v), Some(vec!["HBO".to_owned()]));
    // Without a network the companies are better than nothing; a film has no network.
    let v = serde_json::json!({"production_companies": [{"name": "Company"}]});
    assert_eq!(studios(&v), Some(vec!["Company".to_owned()]));
}

#[tokio::test]
async fn a_page_of_posters_does_not_hold_back_a_question_about_a_title() {
    use std::time::{Duration, Instant};
    let poster = HttpResponse::new(200, png_bytes()).with_header("content-type", "image/png");
    let mock = (0..30).fold(MockTransport::new(), |m, i| {
        m.route_response(&format!("/t/p/w342/p{i}.jpg"), poster.clone())
    });
    let m = Arc::new(mock.route("/movie/603", 200, MOVIE));
    let key = Secret::new("eyJsecret.key.123");
    let c = Arc::new(TmdbClient::with_rate(Shared(m), key, "en-US", "US", 10));
    let start = Instant::now();
    let posters: Vec<_> = (0..30)
        .map(|i| {
            let c = Arc::clone(&c);
            tokio::spawn(async move { c.download_image("w342", &format!("/p{i}.jpg")).await })
        })
        .collect();
    // All of them stand in their queue.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let asked = Instant::now();
    c.raw_json("movie/603", &[]).await.unwrap();
    let waited = asked.elapsed();
    assert!(waited < Duration::from_millis(700), "{waited:?}");
    for p in posters {
        assert!(p.await.unwrap().is_ok());
    }
    // Pictures have a limit as well: twice the one of the questions, so 30 of them take 1.45 s.
    let all = start.elapsed();
    assert!(all > Duration::from_millis(1_400), "{all:?}");
}

/// `engine-requests` tells a 429 by these words and leaves the same call alone for a minute.
#[test]
fn a_429_of_tmdb_is_told_in_words_the_requests_know() {
    let e = TmdbError::RateLimited { retry_after: None };
    assert!(e.to_string().contains("rate limited"), "{e}");
}

/// The first episode was deleted; the others lie in a folder of another name.
#[tokio::test(flavor = "multi_thread")]
async fn series_art_is_looked_for_beside_an_episode_that_is_there() {
    let f = Fix::new();
    let gone = f.movie_dir("Adults (old)/Season 2");
    let here = f.movie_dir("Adults (2025)/Season 2");
    tiny(here.parent().unwrap(), "poster.jpg");
    let series = f.item(ItemKind::Series, None, "sg", "Adults", None, None);
    let sn = Numbers {
        season: Some(2),
        ..Default::default()
    };
    let season = f.item(
        ItemKind::Season,
        Some(series),
        "seg",
        "Season 2",
        Some(sn),
        None,
    );
    let episode = |n: u32, title: &str, dir: &Path| {
        let ep = Numbers {
            season: Some(2),
            episode: Some(n),
            ..Default::default()
        };
        let name = format!("Adults - S02E0{n}.mkv");
        let at = Some((dir, name.as_str()));
        let key = format!("eg{n}");
        f.item(ItemKind::Episode, Some(season), &key, title, Some(ep), at)
    };
    let first = episode(1, "A first one", &gone);
    episode(2, "B second one", &here);
    let file = f.row(first).files[0].id;
    engine_domain::FileRepo::mark_missing(&f.store, file, NOW).unwrap();
    ItemRepo::mark_missing(&f.store, &[first], NOW).unwrap();
    run_all(&f, &[series]).await;
    assert!(has_poster(&f, series));
}

/// A power cut left an empty file under the name of the poster.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_picture_file_is_fetched_again() {
    let f = Fix::new();
    let id = add_matrix(&f);
    let at = f.dir.path().join("cache/tmdb/original");
    fs::create_dir_all(&at).unwrap();
    fs::write(at.join("poster603.jpg"), b"").unwrap();
    MetaJob::new(f.env(), Some(client(&tmdb_mock())))
        .run_item(id)
        .await
        .unwrap();
    assert!(has_poster(&f, id));
}

/// Takes a moment for every picture and counts how many are asked for at the same time.
#[derive(Clone)]
struct SlowPictures {
    inner: Arc<MockTransport>,
    /// Now, and the most so far.
    open: Arc<std::sync::Mutex<(usize, usize)>>,
}

impl HttpTransport for SlowPictures {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
        if !r.url.path().starts_with("/t/p/") {
            return self.inner.send(r).await;
        }
        {
            let mut o = self.open.lock().unwrap();
            o.0 += 1;
            o.1 = o.1.max(o.0);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        self.open.lock().unwrap().0 -= 1;
        self.inner.send(r).await
    }
}

#[test]
fn an_empty_second_tag_does_not_take_the_age_rating_away() {
    for tags in [
        "<mpaa>FSK 16</mpaa><certification></certification>",
        "<mpaa>FSK 16</mpaa><certification> </certification>",
        "<mpaa>FSK 16</mpaa><certification/>",
        "<certification>FSK 16</certification><mpaa></mpaa>",
        "<mpaa></mpaa><certification>FSK 16</certification>",
    ] {
        let text = format!("<movie><title>A</title>{tags}</movie>");
        let n = nfo::parse(text.as_bytes()).unwrap();
        assert_eq!(n.mpaa.as_deref(), Some("FSK 16"), "{tags}");
    }
}

#[test]
fn a_rating_with_a_decimal_comma_is_read() {
    for text in [
        "<movie><rating>7,8</rating></movie>",
        "<movie><ratings><rating name=\"imdb\" max=\"10\"><value>7,8</value></rating></ratings></movie>",
    ] {
        assert_eq!(
            nfo::parse(text.as_bytes()).unwrap().rating,
            Some(7.8),
            "{text}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pictures_of_a_title_are_fetched_side_by_side() {
    let f = Fix::new();
    let id = add_matrix(&f);
    let t = SlowPictures {
        inner: tmdb_mock(),
        open: Arc::default(),
    };
    let c = TmdbClient::with_rate(
        t.clone(),
        Secret::new("eyJsecret.key.123"),
        "en-US",
        "US",
        1000,
    );
    MetaJob::new(f.env(), Some(c)).run_item(id).await.unwrap();
    assert!(has_poster(&f, id));
    let kinds = ImageRepo::list(&f.store, ImageOwner::Item, id).unwrap();
    assert_eq!(kinds.len(), 3, "poster, backdrop, logo");
    let people = f.store.people(id).unwrap();
    let keanu = people.iter().find(|p| p.name == "Keanu Reeves").unwrap();
    let person = keanu.person_id;
    let face = ImageRepo::list(&f.store, ImageOwner::Person, person).unwrap();
    assert_eq!(face.len(), 1);
    assert_eq!(t.open.lock().unwrap().1, 4, "all four at the same time");
}

/// Puts every title back to where a new one starts.
fn all_new(f: &Fix) {
    f.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute_batch("INSERT OR REPLACE INTO item_unread(item_id) SELECT id FROM item")
                .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
}

/// Who waits for the title: everybody with limits, those with an age limit, or nobody.
fn waits(f: &Fix, id: Id) -> &'static str {
    let tags = f.store.inherited_tags(id).unwrap();
    let has = |mark: &str| tags.iter().any(|t| t == mark);
    match (
        has(engine_domain::NFO_UNREAD),
        has(engine_domain::RATING_UNREAD),
    ) {
        (true, _) => "limits",
        (false, true) => "age",
        (false, false) => "nobody",
    }
}

fn why(f: &Fix) -> Option<String> {
    let (_, l) = f.store.unread_problems(1).unwrap();
    l.into_iter().next().map(|u| u.why)
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_title_opens_once_its_nfo_file_was_read_and_not_when_that_fails() {
    let f = Fix::new();
    let (id, dir) = f.add_movie("Der Film (2001)", "Der Film", Some(2001), vec![]);
    let nfo = dir.join("Der Film (2001).nfo");
    let job = MetaJob::<NoNet>::new(f.env(), None);
    let whole = "<movie><title>Der Film</title><tag>Family</tag></movie>";
    let utf16: Vec<u8> = "<movie><tag>Hor"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let bad: [(&[u8], &str); 6] = [
        (b"", "unreadable"),
        (b"<?xml version=\"1.0\"?>\n", "unreadable"),
        (b"<movie><title>Der</movie>", "unreadable"),
        (b"<movie><title>Der Film</title><tag>Hor", "cut off"),
        (b"<!DOCTYPE a><movie></movie>", "unreadable"),
        (&utf16, "unreadable"),
    ];
    for (text, reason) in bad {
        all_new(&f);
        fs::write(&nfo, text).unwrap();
        job.read_first(&[id]).unwrap();
        let text = String::from_utf8_lossy(text);
        assert_eq!(waits(&f, id), "limits", "{text}");
        assert_eq!(why(&f).as_deref(), Some(reason), "{text}");
        // The normal run opens nothing either.
        job.run_item(id).await.unwrap();
        assert_eq!(waits(&f, id), "limits", "{text}");
    }
    // Not followed, and nobody knows what is in it.
    fs::remove_file(&nfo).unwrap();
    let away = f.dir.path().join("away.nfo");
    fs::write(&away, whole).unwrap();
    std::os::unix::fs::symlink(&away, &nfo).unwrap();
    job.read_first(&[id]).unwrap();
    assert_eq!(why(&f).as_deref(), Some("link"));
    // The disk is not there.
    fs::remove_file(&nfo).unwrap();
    let aside = dir.with_extension("aside");
    fs::rename(&dir, &aside).unwrap();
    job.read_first(&[id]).unwrap();
    assert_eq!(why(&f).as_deref(), Some("folder"));
    fs::rename(&aside, &dir).unwrap();
    assert_eq!(waits(&f, id), "limits");

    // A file for people to read, as release groups add it, and no file at all: nothing to wait for.
    for text in [
        Some("\u{2588}\u{2588} GRP & friends <3 \u{2588}\u{2588}"),
        None,
    ] {
        all_new(&f);
        let _ = fs::remove_file(&nfo);
        if let Some(t) = text {
            fs::write(&nfo, t).unwrap();
        }
        job.read_first(&[id]).unwrap();
        assert_eq!(waits(&f, id), "nobody", "{text:?}");
    }
    all_new(&f);
    fs::write(&nfo, whole).unwrap();
    job.read_first(&[id]).unwrap();
    assert_eq!(
        (waits(&f, id), why(&f).as_deref()),
        ("nobody", None::<&str>)
    );
    assert_eq!(f.store.values(id, "tag").unwrap(), ["Family"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_age_limit_waits_until_the_net_answered() {
    let f = Fix::new();
    let (id, _) = f.add_movie("Unknown Film (2020)", "Unknown Film", Some(2020), vec![]);
    all_new(&f);
    let first = MetaJob::<NoNet>::new(f.env(), None).with_net_later(true);
    first.read_first(&[id]).unwrap();
    assert_eq!((waits(&f, id), why(&f)), ("age", None));
    // The net rests (a refused key): only the files were looked at.
    first.run_item(id).await.unwrap();
    assert_eq!(waits(&f, id), "age");
    assert_eq!(why(&f).as_deref(), Some("rating"));
    let m = Arc::new(MockTransport::new().route_response(
        "/search/movie",
        HttpResponse::new(429, b"{}".to_vec()).with_header("Retry-After", "1"),
    ));
    let busy = MetaJob::new(f.env(), Some(client(&m)));
    busy.run_item(id).await.unwrap();
    assert_eq!(waits(&f, id), "age");
    assert_eq!(why(&f).as_deref(), Some("rating"));
    SettingRepo::remove(&f.store, &state_key(&id)).unwrap();
    let m = Arc::new(MockTransport::new().route("/search/movie", 200, EMPTY));
    let job = MetaJob::new(f.env(), Some(client(&m)));
    job.run_item(id).await.unwrap();
    assert_eq!(waits(&f, id), "nobody");

    // Without a net nothing more is going to come.
    all_new(&f);
    let alone = MetaJob::<NoNet>::new(f.env(), None);
    alone.read_first(&[id]).unwrap();
    assert_eq!(waits(&f, id), "nobody");
}

/// How long people with limits wait after an update: `cargo test --release -- --ignored first_look`.
#[test]
#[ignore = "a measurement"]
fn first_look_at_5000_titles() {
    let f = Fix::new();
    let nfo = format!(
        "<movie><title>Film</title><plot>{}</plot><mpaa>FSK 12</mpaa><tag>Family</tag></movie>",
        "A line of the plot. ".repeat(150)
    );
    for n in 0..5000 {
        let name = format!("Film {n} (2001)");
        let (_, dir) = f.add_movie(&name, &format!("Film {n}"), Some(2001), vec![]);
        fs::write(dir.join(format!("{name}.nfo")), &nfo).unwrap();
    }
    all_new(&f);
    let kid = engine_domain::NewUser {
        name: "kid".into(),
        password_hash: None,
        policy: engine_domain::Policy {
            blocked_tags: vec!["Horror".into()],
            ..Default::default()
        },
        now: 1,
    };
    engine_domain::UserRepo::create(&f.store, kid).unwrap();
    let job = MetaJob::<NoNet>::new(f.env(), None);
    let t = std::time::Instant::now();
    let mut first = None;
    loop {
        let ids = f.store.unread(false, 200).unwrap();
        if ids.is_empty() {
            break;
        }
        job.read_first(&ids).unwrap();
        first.get_or_insert(t.elapsed());
    }
    eprintln!("first 200: {first:?}, all 5000: {:?}", t.elapsed());
}
