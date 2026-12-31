//! Shared harness: a seeded library on FakeRepos and an in-process router.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use engine_api_swiftly::{HealthBoard, LiveConfig, NoScan, ServerInfo, V1State};
use engine_auth::hash_password;
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::*;
use engine_testkit::FakeRepos;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub const MOVIE_SIZE: usize = 1000;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct World {
    pub app: Router,
    pub repos: FakeRepos,
    pub core: Core,
    pub segments: Arc<engine_testkit::FakeSegments>,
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
    pub alice: Id,
    pub bob: Id,
    pub root_user: Id,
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
    world_with(LiveConfig::default())
}

/// `live` shortens the socket timers.
pub fn world_with(live: LiveConfig) -> World {
    world_build(live, None, None, true, None, None, true)
}

/// A world whose core also has a metadata repo (people, collections).
pub fn world_meta(meta: Arc<dyn engine_domain::MetaRepo>) -> World {
    world_build(
        LiveConfig::default(),
        Some(meta),
        None,
        true,
        None,
        None,
        true,
    )
}

/// The compatibility switch `anonymous_images` off: item images need a token (decision S1).
pub fn world_token_images() -> World {
    world_build(LiveConfig::default(), None, None, false, None, None, true)
}

/// A world whose core has a metadata repo and a provider identifier (re-match, edit, pictures).
pub fn world_ident(
    meta: Arc<dyn engine_domain::MetaRepo>,
    ident: Arc<dyn engine_domain::Identifier>,
) -> World {
    world_build(
        LiveConfig::default(),
        Some(meta),
        Some(ident),
        true,
        None,
        None,
        true,
    )
}

/// A world whose core can also identify albums and artists (MusicBrainz is a fake).
pub fn world_music_ident(music: Arc<dyn engine_domain::music_requests::MusicIdentifier>) -> World {
    world_build(
        LiveConfig::default(),
        None,
        None,
        true,
        Some(music),
        None,
        true,
    )
}

/// The beta as shipped: the hidden "Advanced" switch is off (every other world turns it on, so the
/// tests of the hidden features keep exercising them).
pub fn world_beta() -> World {
    world_build(LiveConfig::default(), None, None, true, None, None, false)
}

/// A world whose core also has a catalog of pre-made mobile copies.
pub fn world_optimized(repo: Arc<dyn engine_domain::OptimizedRepo>) -> World {
    world_build(
        LiveConfig::default(),
        None,
        None,
        true,
        None,
        Some(repo),
        true,
    )
}

/// A world whose engine plans as if a converter were there ("convert video" on, no ffmpeg behind it).
pub fn world_converting() -> World {
    let w = world_core(
        LiveConfig::default(),
        None,
        None,
        true,
        None,
        None,
        true,
        |c| c.with_decider(Arc::new(engine_core::LadderDecider { transcoder: true })),
    );
    engine_domain::SettingRepo::set(&w.repos, "transcoding.enabled", serde_json::json!(true), 1)
        .unwrap();
    w
}

/// A world with a converter that keeps its files below `cache`; there is no ffmpeg behind it.
pub fn world_with_cache(cache: PathBuf) -> World {
    let mut limits = engine_ffmpeg::Limits::auto(false);
    limits.min_free_bytes = 0;
    let m = engine_ffmpeg::TranscodeManager::new(
        "/nowhere/ffmpeg".into(),
        "/nowhere/ffprobe".into(),
        cache,
        engine_ffmpeg::HwInfo::none("test"),
        limits,
    );
    world_core(
        LiveConfig::default(),
        None,
        None,
        true,
        None,
        None,
        true,
        |c| c.with_transcoder(m),
    )
}

/// A world whose engine keeps the pictures of its people below `dir`.
pub fn world_avatars(dir: PathBuf) -> World {
    world_core(
        LiveConfig::default(),
        None,
        None,
        true,
        None,
        None,
        true,
        |c| c.with_avatar_dir(dir),
    )
}

/// A world whose engine sits in a container with one card of `kind`: 172.18.0.6, gateway 172.18.0.1.
/// `sure` = the server can tell its network.
pub fn world_in_container(kind: &str, sure: bool) -> World {
    let card = engine_auth::Link {
        name: "eth0".into(),
        kind: kind.into(),
        addrs: vec![([172, 18, 0, 6].into(), 16)],
    };
    let near = engine_auth::Neighbours::judge(&engine_auth::Seen {
        kubernetes: !sure,
        host: false,
        links: Some(vec![card]),
        gateways: vec![[172, 18, 0, 1].into()],
        arp: "head\n172.18.0.1 0x1 0x2 02:42:ac:12:00:01 * eth0\n".into(),
        hosts: "172.18.0.6 0123456789ab\n".into(),
    });
    world_core(
        LiveConfig::default(),
        None,
        None,
        true,
        None,
        None,
        true,
        |c| c.with_neighbours(engine_auth::NeighbourWatch::fixed(near)),
    )
}

/// Like the server without `SWIFTLY_MUSIC`: the app of `world()` has the switch on.
pub fn without_music(w: &World) -> Router {
    engine_api_swiftly::router(V1State {
        core: w.core.clone(),
        health: HealthBoard::default(),
        scan: Arc::new(NoScan),
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: None,
        setup_token_file: None,
    })
}

const MASTER: &[u8] = b"test-master-key";

/// Gives a music service a Lidarr that is connected in the settings (nothing ever talks to it).
pub fn with_connected_lidarr(
    music: engine_requests::MusicRequests,
    store: &engine_db::Store,
) -> engine_requests::MusicRequests {
    let seal = engine_requests::crypto::Seal::new(MASTER);
    let key: String = seal
        .seal("test-key", b"music-lidarr")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    SettingRepo::set(
        store,
        "music_requests.lidarr",
        serde_json::json!({"url": "http://192.168.1.5:8686", "key": key, "qualityProfileId": 1,
            "metadataProfileId": 1, "rootFolder": "/music", "monitor": "all",
            "monitorNewItems": "all", "enabled": true}),
        1,
    )
    .unwrap();
    music.with_lidarr(
        Arc::new(engine_requests::HttpLidarrConnector),
        seal,
        Arc::new(store.clone()),
    )
}

/// With a slskd that is saved and on. Nothing is asked of it.
pub fn with_connected_slskd(
    music: engine_requests::MusicRequests,
    store: &engine_db::Store,
    have: Arc<dyn engine_domain::music_requests::MusicAvailabilityRepo>,
) -> engine_requests::MusicRequests {
    struct Nothing;
    impl engine_domain::music_requests::MusicAlbumInfo for Nothing {
        fn tracks(&self, _: &str) -> engine_domain::music_requests::AlbumFut<'_> {
            Box::pin(async { Ok(None) })
        }
    }
    impl engine_requests::ImportTrigger for Nothing {
        fn scan(&self, _: std::path::PathBuf) {}
    }
    let seal = engine_requests::crypto::Seal::new(MASTER);
    let key: String = seal
        .seal("test-key", b"music-slskd")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    SettingRepo::set(
        store,
        "music_requests.slskd",
        serde_json::json!({"url": "http://192.168.1.5:5030", "key": key, "downloadsDir": "/downloads",
            "mode": "fallback", "formats": ["flac"], "minSpeedKib": 0, "enabled": true}),
        1,
    )
    .unwrap();
    music.with_slskd(
        Arc::new(engine_requests::HttpSlskdConnector),
        seal,
        have,
        Arc::new(Nothing),
        Arc::new(Nothing),
    )
}

fn world_build(
    live: LiveConfig,
    meta: Option<Arc<dyn engine_domain::MetaRepo>>,
    ident: Option<Arc<dyn engine_domain::Identifier>>,
    anonymous_images: bool,
    music: Option<Arc<dyn engine_domain::music_requests::MusicIdentifier>>,
    optimized: Option<Arc<dyn engine_domain::OptimizedRepo>>,
    advanced: bool,
) -> World {
    world_core(
        live,
        meta,
        ident,
        anonymous_images,
        music,
        optimized,
        advanced,
        |c| c,
    )
}

/// `tune` changes the core right after its construction.
#[allow(clippy::too_many_arguments)]
fn world_core(
    live: LiveConfig,
    meta: Option<Arc<dyn engine_domain::MetaRepo>>,
    ident: Option<Arc<dyn engine_domain::Identifier>>,
    anonymous_images: bool,
    music: Option<Arc<dyn engine_domain::music_requests::MusicIdentifier>>,
    optimized: Option<Arc<dyn engine_domain::OptimizedRepo>>,
    advanced: bool,
    tune: impl FnOnce(Core) -> Core,
) -> World {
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

    let root_user = UserRepo::create(
        &repos,
        NewUser {
            name: "root".into(),
            password_hash: Some(hash_password("secret-pass").unwrap()),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();

    if optimized.is_some() {
        // Pre-made copies are off by default and need "convert video" (beta).
        for k in ["optimize.enabled", "transcoding.enabled"] {
            engine_domain::SettingRepo::set(&repos, k, serde_json::json!(true), 1).unwrap();
        }
    }
    if advanced {
        engine_domain::SettingRepo::set(&repos, "advanced.features", serde_json::json!(true), 1)
            .unwrap();
    }
    let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
    let c2 = Arc::clone(&clock);
    let core = Core::with_clock(
        Repos::from_one(repos.clone()),
        CoreConfig {
            server_id: Id::from_bytes([0xab; 16]),
            server_name: "Test Engine".into(),
            quick_connect_enabled: true,
        },
        Box::new(move || c2.load(Ordering::SeqCst)),
    );
    let core = tune(core);
    let segments = Arc::new(engine_testkit::FakeSegments::default());
    let core = core
        .with_segments(Arc::clone(&segments) as _)
        .with_invites(Arc::new(repos.clone()))
        .with_activity(Arc::new(repos.clone()))
        .with_playlists(Arc::new(MemPlaylists::default()))
        .with_follows(Arc::new(repos.clone()))
        .with_subtitle_dir(root.join("subtitles"))
        .with_anonymous_images(anonymous_images);
    let core = match meta {
        Some(m) => core.with_meta(m),
        None => core,
    };
    let core = match ident {
        Some(i) => core.with_identifier(i),
        None => core,
    };
    let core = match music {
        Some(m) => core.with_music_identifier(m),
        None => core,
    };
    let core = match optimized {
        Some(o) => core
            .with_optimized(o)
            .with_trickplay_cache(root.join("cache")),
        None => core,
    };
    let app = engine_api_swiftly::router_with_live(
        V1State {
            core: core.clone(),
            health: HealthBoard::default(),
            scan: Arc::new(NoScan),
            info: Arc::new(ServerInfo {
                version: "0".into(),
                started_at: 0,
            }),
            setup_token: None,
            setup_token_file: None,
        },
        std::time::Duration::from_secs(30),
        live,
    )
    .layer(axum::Extension(engine_api_swiftly::MusicOn));
    World {
        app,
        repos,
        core,
        segments,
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
        alice: alice.id,
        bob: bob.id,
        root_user: root_user.id,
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

pub fn get(uri: &str) -> Req<'static> {
    Req {
        method: Method::GET,
        uri: uri.into(),
        headers: vec![],
        body: None,
    }
}

pub struct Req<'a> {
    pub method: Method,
    pub uri: String,
    pub headers: Vec<(&'a str, String)>,
    pub body: Option<Vec<u8>>,
}

impl<'a> Req<'a> {
    pub fn method(mut self, m: Method) -> Self {
        self.method = m;
        self
    }
    pub fn token(mut self, t: &str) -> Self {
        self.headers.push(("authorization", format!("Bearer {t}")));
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
}

impl World {
    /// Adds visible movies to the Movies library in one batch and wakes the sockets (a commit).
    pub fn add_movies(&self, titles: &[String]) -> Vec<Id> {
        let dir = DirRef {
            library: self.lib_movies,
            abs_path: self.root.join("movies"),
        };
        let batch = titles
            .iter()
            .enumerate()
            .map(|(n, t)| {
                let mut up = item(
                    self.lib_movies,
                    ItemKind::Movie,
                    t,
                    &format!("movie:new:{t}"),
                    None,
                    None,
                    vec![file(&dir, &format!("{t}.mkv"), MOVIE_SIZE as u64)],
                );
                // Different movies never share a TMDB id (lists show one title once).
                up.provider_ids = vec![(Provider::Tmdb, format!("9{n}"))];
                up
            })
            .collect();
        let ids = ItemRepo::upsert_batch(&self.repos, batch).unwrap();
        self.core.hub().poke();
        ids
    }

    pub async fn send(&self, r: Req<'_>) -> Resp {
        let mut b = Request::builder().method(r.method).uri(&r.uri);
        for (k, v) in &r.headers {
            b = b.header(*k, v);
        }
        let req = b.body(Body::from(r.body.unwrap_or_default())).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        let body = body.collect().await.unwrap().to_bytes().to_vec();
        Resp {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }

    /// A real user token from `POST /auth/login` on its own device.
    pub async fn login_on(&self, user: &str, device: &str) -> String {
        let r = self
            .send(
                get("/auth/login")
                    .method(Method::POST)
                    .json(serde_json::json!(
                        {"username": user, "password": "secret-pass", "deviceId": device}
                    )),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "login {user}");
        r.json()["token"].as_str().unwrap().to_owned()
    }

    pub async fn login(&self, user: &str) -> String {
        self.login_on(user, "dev-1").await
    }

    /// Serves the app on a local port (WebSocket tests).
    pub async fn serve(&self) -> std::net::SocketAddr {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let app = self.app.clone();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        addr
    }

    /// An authenticated session of a user (for core calls the API has no route for).
    pub fn session(&self, token: &str) -> engine_core::Session {
        self.core.authenticate(token, None).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A playlist and its places: (entry id, item id).
type StoredPlaylist = (Playlist, Vec<(Id, Id)>);

/// A playlist store in memory (the real one is the database `Store`, which the fake library of
/// these tests does not share): entries name their item directly.
#[derive(Default)]
pub struct MemPlaylists {
    lists: std::sync::Mutex<Vec<StoredPlaylist>>,
    next: AtomicU32,
}

impl MemPlaylists {
    fn fresh(&self) -> Id {
        let mut b = [0xee; 16];
        b[..4].copy_from_slice(&(self.next.fetch_add(1, Ordering::SeqCst) + 1).to_be_bytes());
        Id::from_bytes(b)
    }
}

impl PlaylistRepo for MemPlaylists {
    fn create_playlist(&self, mut p: Playlist, entries: Vec<NewEntry>) -> Result<()> {
        let rows: Vec<(Id, Id)> = entries.iter().map(|e| (self.fresh(), e.item)).collect();
        p.entry_count = u32::try_from(rows.len()).unwrap();
        self.lists.lock().unwrap().push((p, rows));
        Ok(())
    }
    fn playlist(&self, id: Id) -> Result<Option<Playlist>> {
        Ok(self
            .lists
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| p.id == id)
            .map(|(p, _)| p.clone()))
    }
    fn playlists_of(&self, owner: Id) -> Result<Vec<Playlist>> {
        let mut out: Vec<Playlist> = self
            .lists
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p.owner == owner)
            .map(|(p, _)| p.clone())
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        Ok(out)
    }
    fn rename_playlist(&self, id: Id, name: &str, now: i64) -> Result<()> {
        if let Some((p, _)) = self
            .lists
            .lock()
            .unwrap()
            .iter_mut()
            .find(|(p, _)| p.id == id)
        {
            p.name = name.to_owned();
            p.updated_at = now;
        }
        Ok(())
    }
    fn delete_playlist(&self, id: Id) -> Result<bool> {
        let mut l = self.lists.lock().unwrap();
        let before = l.len();
        l.retain(|(p, _)| p.id != id);
        Ok(l.len() != before)
    }
    fn add_entries(
        &self,
        id: Id,
        entries: Vec<NewEntry>,
        position: Option<i64>,
        now: i64,
    ) -> Result<Vec<Id>> {
        let mut l = self.lists.lock().unwrap();
        let Some((p, rows)) = l.iter_mut().find(|(p, _)| p.id == id) else {
            return Err(EngineError::NotFound);
        };
        let new: Vec<(Id, Id)> = entries.iter().map(|e| (self.fresh(), e.item)).collect();
        let at = match position {
            Some(n) if n <= 0 => 0,
            Some(n) => usize::try_from(n).unwrap().min(rows.len()),
            None => rows.len(),
        };
        let ids = new.iter().map(|r| r.0).collect();
        rows.splice(at..at, new);
        p.entry_count = u32::try_from(rows.len()).unwrap();
        p.updated_at = now;
        Ok(ids)
    }
    fn entries(&self, id: Id) -> Result<Vec<PlaylistEntry>> {
        Ok(self
            .lists
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| p.id == id)
            .map(|(_, rows)| {
                rows.iter()
                    .enumerate()
                    .map(|(i, (e, item))| PlaylistEntry {
                        id: *e,
                        pos: u32::try_from(i).unwrap(),
                        item: Some(*item),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn move_entry(&self, id: Id, entry: Id, new_pos: i64, now: i64) -> Result<bool> {
        let mut l = self.lists.lock().unwrap();
        let Some((p, rows)) = l.iter_mut().find(|(p, _)| p.id == id) else {
            return Ok(false);
        };
        let Some(from) = rows.iter().position(|r| r.0 == entry) else {
            return Ok(false);
        };
        let row = rows.remove(from);
        let to = usize::try_from(new_pos.max(0)).unwrap().min(rows.len());
        rows.insert(to, row);
        p.updated_at = now;
        Ok(true)
    }
    fn remove_entries(&self, id: Id, entries: &[Id], now: i64) -> Result<u32> {
        let mut l = self.lists.lock().unwrap();
        let Some((p, rows)) = l.iter_mut().find(|(p, _)| p.id == id) else {
            return Ok(0);
        };
        let before = rows.len();
        rows.retain(|r| !entries.contains(&r.0));
        p.entry_count = u32::try_from(rows.len()).unwrap();
        p.updated_at = now;
        Ok(u32::try_from(before - rows.len()).unwrap())
    }
}
