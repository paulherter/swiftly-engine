//! Shared harness: a seeded library on FakeRepos and an in-process router.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use engine_auth::hash_password;
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::*;
use engine_testkit::FakeRepos;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub mod sdk;

pub const AUTH: &str =
    r#"MediaBrowser Client="Swiftly", Device="Test Phone", DeviceId="dev-1", Version="1.0""#;
pub const MOVIE_SIZE: usize = 1000;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct World {
    pub app: Router,
    pub repos: FakeRepos,
    pub core: Core,
    pub clock: Arc<AtomicI64>,
    pub root: PathBuf,
    pub lib_movies: Id,
    pub lib_shows: Id,
    pub lib_private: Id,
    pub movie: Id,
    pub secret_movie: Id,
    pub series: Id,
    pub season1: Id,
    pub ep1: Id,
    pub ep2: Id,
    pub ep1_file: Id,
    pub movie_file: Id,
    pub alice: Id,
    pub bob: Id,
}

pub fn bytes_of(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

fn info() -> Tier1Info {
    let v = StreamRow {
        idx: 0,
        kind: Some(StreamKind::Video),
        codec: Some("h264".into()),
        width: Some(1920),
        height: Some(1080),
        is_default: true,
        frame_rate: Some(23.976),
        video_range: Some("sdr".into()),
        ..StreamRow::default()
    };
    let a = StreamRow {
        idx: 1,
        kind: Some(StreamKind::Audio),
        codec: Some("eac3".into()),
        language: Some("eng".into()),
        channels: Some(6),
        channel_layout: Some("5.1".into()),
        is_default: true,
        ..StreamRow::default()
    };
    let s = StreamRow {
        idx: 2,
        kind: Some(StreamKind::Subtitle),
        codec: Some("subrip".into()),
        language: Some("eng".into()),
        ..StreamRow::default()
    };
    Tier1Info {
        container: "matroska,webm".into(),
        duration_ms: Some(100_000),
        bitrate: Some(8_000_000),
        streams: vec![v, a, s],
        tags: None,
    }
}

pub fn item(
    lib: Id,
    kind: ItemKind,
    title: &str,
    key: &str,
    parent: Option<ParentRef>,
    numbers: Option<Numbers>,
    files: Vec<FileUpsert>,
) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: key.into(),
        content_key: key.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2020),
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: vec![(Provider::Tmdb, "603".into())],
        files,
    }
}

pub fn file(dir: &DirRef, name: &str, size: u64) -> FileUpsert {
    FileUpsert {
        dir: dir.clone(),
        name: name.into(),
        size,
        mtime_ns: 5,
        created_ms: None,
        inode: None,
        kind: FileKind::Video,
        part_no: None,
        version_label: None,
        probe_tier: 1,
        media: Some(info()),
        existing_file: None,
    }
}

pub fn world() -> World {
    world_with(|c| c)
}

/// `wrap` adds optional parts to the core (metadata, image service, identifier).
pub fn world_with(wrap: impl FnOnce(Core) -> Core) -> World {
    build(true, wrap)
}

/// A server with Quick Connect switched off.
pub fn world_without_quick_connect() -> World {
    build(false, |c| c)
}

/// A server that may delete files of the library (locked in the versions that ship).
pub fn world_that_deletes() -> World {
    build(true, |c| c.with_delete_files_released(true))
}

fn build(quick_connect_enabled: bool, wrap: impl FnOnce(Core) -> Core) -> World {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("engine-capi-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (d_movies, d_shows, d_priv) = (
        root.join("movies"),
        root.join("shows"),
        root.join("private"),
    );
    for d in [&d_movies, &d_shows, &d_priv] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(d_movies.join("Movie (2020).mkv"), bytes_of(MOVIE_SIZE)).unwrap();
    std::fs::write(d_shows.join("S01E01.mkv"), bytes_of(MOVIE_SIZE)).unwrap();
    std::fs::write(d_shows.join("S01E02.mkv"), bytes_of(MOVIE_SIZE)).unwrap();
    std::fs::write(d_priv.join("Secret (2021).mkv"), bytes_of(MOVIE_SIZE)).unwrap();
    std::fs::write(root.join("outside.mkv"), b"outside the library").unwrap();
    std::fs::write(d_movies.join("poster.jpg"), [0xff, 0xd8, 0xff, 0xd9]).unwrap();

    let repos = FakeRepos::new();
    // Tests that bring a transcoder expect conversion to work: the switch is on unless a test
    // turns it off (a fresh real install starts with it off).
    SettingRepo::set(&repos, "transcoding.enabled", serde_json::json!(true), 0).unwrap();
    // The beta hides deleting library files behind the "Advanced" switch; these tests judge the
    // Jellyfin routes themselves.
    SettingRepo::set(&repos, "advanced.features", serde_json::json!(true), 0).unwrap();
    let lm = LibraryRepo::create(
        &repos,
        NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            roots: vec![d_movies.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let ls = LibraryRepo::create(
        &repos,
        NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            roots: vec![d_shows.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let lp = LibraryRepo::create(
        &repos,
        NewLibrary {
            name: "Private".into(),
            kind: LibraryKind::Movies,
            roots: vec![d_priv.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let dir = |lib: &Library, p: &Path| {
        let r = DirRef {
            library: lib.id,
            abs_path: p.to_path_buf(),
        };
        DirRepo::upsert(&repos, &r, None, 0, 0, 0, 1).unwrap();
        r
    };
    let (dm, ds, dp) = (dir(&lm, &d_movies), dir(&ls, &d_shows), dir(&lp, &d_priv));
    let m = ItemRepo::upsert_batch(
        &repos,
        vec![item(
            lm.id,
            ItemKind::Movie,
            "Movie",
            "movie:1",
            None,
            None,
            vec![file(&dm, "Movie (2020).mkv", MOVIE_SIZE as u64)],
        )],
    )
    .unwrap();
    let sm = ItemRepo::upsert_batch(
        &repos,
        vec![item(
            lp.id,
            ItemKind::Movie,
            "Secret",
            "movie:2",
            None,
            None,
            vec![file(&dp, "Secret (2021).mkv", MOVIE_SIZE as u64)],
        )],
    )
    .unwrap();
    let nums = |s, e| {
        Some(Numbers {
            season: Some(s),
            episode: e,
            ..Numbers::default()
        })
    };
    let t = ItemRepo::upsert_batch(
        &repos,
        vec![
            item(
                ls.id,
                ItemKind::Series,
                "Show",
                "series:1",
                None,
                None,
                vec![],
            ),
            item(
                ls.id,
                ItemKind::Season,
                "Season 1",
                "series:1:s1",
                Some(ParentRef::InBatch(0)),
                nums(1, None),
                vec![],
            ),
            item(
                ls.id,
                ItemKind::Episode,
                "Pilot",
                "series:1:s1e1",
                Some(ParentRef::InBatch(1)),
                nums(1, Some(1)),
                vec![file(&ds, "S01E01.mkv", MOVIE_SIZE as u64)],
            ),
            item(
                ls.id,
                ItemKind::Episode,
                "Second",
                "series:1:s1e2",
                Some(ParentRef::InBatch(1)),
                nums(1, Some(2)),
                vec![file(&ds, "S01E02.mkv", MOVIE_SIZE as u64)],
            ),
        ],
    )
    .unwrap();
    ImageRepo::set(
        &repos,
        ImageRow {
            id: Id::from_bytes([9; 16]),
            owner: ImageOwner::Item,
            owner_id: m[0],
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: root
                .join("movies")
                .join("poster.jpg")
                .to_string_lossy()
                .into_owned(),
            width: Some(2),
            height: Some(3),
            blurhash: None,
            dominant_rgb: None,
            tag: "tag123".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    let movie_file = ItemRepo::by_id(&repos, m[0]).unwrap().unwrap().files[0].id;
    let ep1_file = ItemRepo::by_id(&repos, t[2]).unwrap().unwrap().files[0].id;

    let pw = hash_password("secret-pass").unwrap();
    let alice = UserRepo::create(
        &repos,
        NewUser {
            name: "alice".into(),
            password_hash: Some(pw.clone()),
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let bob_policy = Policy {
        enable_all_folders: false,
        enabled_folders: vec![lm.id],
        ..Policy::default()
    };
    let bob = UserRepo::create(
        &repos,
        NewUser {
            name: "bob".into(),
            password_hash: Some(pw),
            policy: bob_policy,
            now: 1,
        },
    )
    .unwrap();

    let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
    let c2 = Arc::clone(&clock);
    let core = Core::with_clock(
        Repos::from_one(repos.clone()),
        CoreConfig {
            server_id: Id::from_bytes([0xab; 16]),
            server_name: "Test Engine".into(),
            quick_connect_enabled,
        },
        Box::new(move || c2.load(Ordering::SeqCst)),
    )
    .with_activity(Arc::new(repos.clone()));
    let core = wrap(core);
    let app = engine_api_jellyfin::router(core.clone());
    World {
        app,
        repos,
        core,
        clock,
        root,
        lib_movies: lm.id,
        lib_shows: ls.id,
        lib_private: lp.id,
        movie: m[0],
        secret_movie: sm[0],
        series: t[0],
        season1: t[1],
        ep1: t[2],
        ep2: t[3],
        ep1_file,
        movie_file,
        alice: alice.id,
        bob: bob.id,
    }
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

pub struct Req<'a> {
    pub method: Method,
    pub uri: String,
    pub headers: Vec<(&'a str, String)>,
    pub body: Option<Vec<u8>>,
    pub peer: Option<IpAddr>,
}

pub fn get(uri: &str) -> Req<'static> {
    Req {
        method: Method::GET,
        uri: uri.into(),
        headers: vec![("authorization", AUTH.into())],
        body: None,
        peer: None,
    }
}

/// Like `get`, but the client says it is the device `device` (device rules, session limits).
pub fn get_dev(uri: &str, device: &str) -> Req<'static> {
    let mut r = get(uri);
    r.headers[0].1 = AUTH.replace("dev-1", device);
    r
}

impl<'a> Req<'a> {
    pub fn method(mut self, m: Method) -> Self {
        self.method = m;
        self
    }
    pub fn token(mut self, t: &str) -> Self {
        self.headers.push(("x-emby-token", t.into()));
        self
    }
    pub fn header(mut self, k: &'a str, v: &str) -> Self {
        self.headers.push((k, v.into()));
        self
    }
    pub fn json(mut self, v: Value) -> Self {
        self.headers
            .push(("content-type", "application/json".into()));
        self.body = Some(serde_json::to_vec(&v).unwrap());
        self
    }
    pub fn peer(mut self, ip: &str) -> Self {
        self.peer = ip.parse().ok();
        self
    }
}

impl World {
    pub async fn send(&self, r: Req<'_>) -> Resp {
        let mut b = Request::builder().method(r.method).uri(&r.uri);
        for (k, v) in &r.headers {
            b = b.header(*k, v);
        }
        let mut req = b.body(Body::from(r.body.unwrap_or_default())).unwrap();
        if let Some(ip) = r.peer {
            req.extensions_mut()
                .insert(engine_api_jellyfin::TestPeer(ip));
        }
        let res = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        let body = body.collect().await.unwrap().to_bytes().to_vec();
        Resp {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }

    pub async fn login(&self, user: &str) -> String {
        let r = self
            .send(
                get("/Users/AuthenticateByName")
                    .method(Method::POST)
                    .json(serde_json::json!({"Username": user, "Pw": "secret-pass"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "login {user}");
        r.json()["AccessToken"].as_str().unwrap().to_owned()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
