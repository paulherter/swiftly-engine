//! The request use cases over a real database: rights, quota, IDOR, key masking, sending,
//! and availability after the library changes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::requests::{
    ArrExtras, ArrKind, DiscoverCard, QuotaDefaults, RequestFilter, RequestKind, RequestPerm,
    RequestRights, RequestState, SeasonInfo, TitleDetail,
};
use engine_domain::{EngineError, Event, EventSink, Id, Policy};
use engine_requests::arr::{
    AddMovie, AddSeries, ArrApi, ArrConnector, ArrError, ArrStatus, EpisodeRow, FileRow, Fut,
    HistoryRow, Holding, Named, QueueItem, RootFolder, Tracked,
};
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{
    Actor, ArrInput, AutoOutcome, Doomed, EditRequest, NewRequest, Quiet, Requests, RequestsConfig,
};

#[derive(Default)]
struct Sink(Mutex<Vec<Event>>);
impl EventSink for Sink {
    fn emit(&self, e: Event) {
        self.0.lock().unwrap().push(e);
    }
}

#[derive(Clone, Default)]
struct Fake {
    /// "ok", "net" (unreachable) or "refuse" (HTTP 400).
    mode: Arc<Mutex<&'static str>>,
    root: std::path::PathBuf,
    added: Arc<Mutex<Vec<String>>>,
    queue: Arc<Mutex<Vec<QueueItem>>>,
    /// Every series as the client got it (profile, folder, tags, language, flags).
    series: Arc<Mutex<Vec<AddSeries>>>,
    /// The files the services have, in the order they fetched them: history and number follow from it.
    files: Arc<Mutex<Vec<FakeFile>>>,
    /// The names of the files the service was told to delete.
    deleted: Arc<Mutex<Vec<String>>>,
    /// What the history of the service holds (`failed_downloads`).
    failed: Arc<Mutex<Vec<engine_requests::arr::FailedDownload>>>,
    /// The seasons `files` answers (a film with a file: `[0]`).
    seasons_there: Arc<Mutex<Vec<u32>>>,
    /// What `not_stuck` answers.
    has_file: Arc<Mutex<bool>>,
    /// The `user_tag` of every title sent (movies and series).
    user_tags: Arc<Mutex<Vec<Option<String>>>>,
    /// Adds under way in mode "slow": a second one meanwhile is refused like Radarr does it (409).
    adding: Arc<std::sync::atomic::AtomicU32>,
    /// A Sonarr with a second profile (7) and a second folder (`/anime`).
    sonarr: Arc<std::sync::atomic::AtomicBool>,
}
impl Fake {
    fn is_sonarr(&self) -> bool {
        self.sonarr.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A file a service fetched by itself. It is film number 42 or show number 9, whatever the title.
#[derive(Clone)]
struct FakeFile {
    title: i64,
    season: u32,
    path: std::path::PathBuf,
    gone: bool,
}

struct FakeApi(Fake);
impl ArrApi for FakeApi {
    fn status(&self) -> Fut<'_, ArrStatus> {
        let app = if self.0.is_sonarr() {
            "Sonarr"
        } else {
            "Radarr"
        };
        let proxy = *self.0.mode.lock().unwrap() == "proxy";
        Box::pin(async move {
            if proxy {
                return Err(ArrError::Parse);
            }
            Ok(ArrStatus {
                app: app.into(),
                version: "5".into(),
            })
        })
    }
    fn profiles(&self) -> Fut<'_, Vec<Named>> {
        let mut l = vec![Named {
            id: 4,
            name: "HD".into(),
        }];
        if self.0.is_sonarr() {
            l.push(Named {
                id: 7,
                name: "Anime".into(),
            });
        }
        Box::pin(async move { Ok(l) })
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        let mut l = vec![RootFolder {
            id: 1,
            path: "/media".into(),
            free_space: None,
        }];
        if self.0.is_sonarr() {
            l.push(RootFolder {
                id: 2,
                path: "/anime".into(),
                free_space: None,
            });
        }
        Box::pin(async move { Ok(l) })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn title_tags(&self, _: i64) -> Fut<'_, Option<(i64, Vec<i64>)>> {
        Box::pin(async { Ok(None) })
    }
    fn language_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async {
            Ok(vec![Named {
                id: 1,
                name: "English".into(),
            }])
        })
    }
    fn add_movie(&self, a: &AddMovie) -> Fut<'_, i64> {
        let line = format!(
            "movie {} profile {} folder {}",
            a.tmdb_id, a.profile_id, a.root_folder
        );
        self.0.user_tags.lock().unwrap().push(a.user_tag.clone());
        Box::pin(async move { self.add(line, 42).await })
    }
    fn add_series(&self, a: &AddSeries) -> Fut<'_, i64> {
        let line = format!("series {} seasons {:?}", a.tvdb_id, a.seasons);
        self.0.series.lock().unwrap().push(a.clone());
        self.0.user_tags.lock().unwrap().push(a.user_tag.clone());
        Box::pin(async move { self.add(line, 9).await })
    }
    fn queue(&self) -> Fut<'_, Vec<QueueItem>> {
        let q = self.0.queue.lock().unwrap().clone();
        Box::pin(async move { Ok(q) })
    }
    fn failed_downloads(&self, after: i64) -> Fut<'_, Vec<engine_requests::arr::FailedDownload>> {
        let f: Vec<_> = self
            .0
            .failed
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.history_id > after)
            .cloned()
            .collect();
        Box::pin(async move { Ok(f) })
    }
    fn not_stuck<'a>(&'a self, _id: i64, _: &'a [u32]) -> Fut<'a, bool> {
        let v = *self.0.has_file.lock().unwrap();
        Box::pin(async move { Ok(v) })
    }
    fn holding(&self, number: i64, title: i64) -> Fut<'_, Holding> {
        let all = self.0.files.lock().unwrap().clone();
        let n = |i: usize| Some(i as i64 + 1);
        let mine = || {
            all.iter()
                .enumerate()
                .filter(move |(_, f)| f.title == title)
        };
        let live = || mine().filter(|(_, f)| !f.gone);
        let path = |f: &FakeFile| Some(f.path.to_str().unwrap().to_owned());
        let files: Vec<FileRow> = live()
            .map(|(i, f)| FileRow {
                id: n(i),
                owner: Some(number),
                season: Some(f.season),
                path: path(f),
                size: Some(1),
                added: Some(0),
            })
            .collect();
        let episodes = live()
            .map(|(i, f)| EpisodeRow {
                id: n(i),
                owner: Some(number),
                season: Some(f.season),
                number: Some(1),
                has_file: Some(true),
                file: n(i),
                ..Default::default()
            })
            .collect();
        let row = |i: usize, f: &FakeFile, kind: &str, id: i64| HistoryRow {
            id: Some(id),
            owner: Some(number),
            kind: Some(kind.into()),
            download: Some(format!("d{i}")),
            path: path(f).filter(|_| kind != "grabbed"),
            at: Some(0),
            ..Default::default()
        };
        let history = mine().flat_map(|(i, f)| {
            let id = 2 * i as i64 + 1;
            [
                row(i, f, "grabbed", id),
                row(i, f, "downloadFolderImported", id + 1),
            ]
        });
        let here = Holding {
            number: Some(number),
            title: Some(title),
            added: Some("2026-01-01T00:00:00Z".into()),
            folder: Some(self.0.folder().to_str().unwrap().into()),
            filled: Some(files.len() as u64),
            files: Some(files),
            episodes: Some(episodes),
            history: Some(history.collect()),
            ..Default::default()
        };
        Box::pin(async move { self.up().map(|()| here) })
    }
    fn files(&self, _: i64, _: i64) -> Fut<'_, Vec<u32>> {
        let have = self.0.seasons_there.lock().unwrap().clone();
        Box::pin(async move { Ok(have) })
    }
    fn title_files(&self, _: i64) -> Fut<'_, Vec<FileRow>> {
        Box::pin(async { self.up().map(|()| Vec::new()) })
    }
    fn history_end(&self) -> Fut<'_, i64> {
        let n = 2 * self.0.files.lock().unwrap().len() as i64;
        Box::pin(async move { self.up().map(|()| n) })
    }
    fn quiet(&self, _: &Quiet) -> Fut<'_, ()> {
        Box::pin(async { self.up() })
    }
    fn delete_file(&self, d: &Doomed) -> Fut<'_, ()> {
        let (i, path) = (d.file() as usize - 1, d.path().to_owned());
        Box::pin(async move {
            self.up()?;
            let f = &mut self.0.files.lock().unwrap()[i];
            assert_eq!(f.path.to_str().unwrap(), path);
            f.gone = true;
            std::fs::remove_file(&path).unwrap();
            let name = f.path.file_name().unwrap().to_str().unwrap().to_owned();
            self.0.deleted.lock().unwrap().push(name);
            Ok(())
        })
    }
}
impl FakeApi {
    async fn add(&self, line: String, id: i64) -> Result<i64, ArrError> {
        use std::sync::atomic::Ordering::SeqCst;
        let slow = *self.0.mode.lock().unwrap() == "slow";
        if slow {
            if self.0.adding.fetch_add(1, SeqCst) > 0 {
                return Err(ArrError::Http(409, "UNIQUE constraint failed".into()));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            self.0.adding.store(0, SeqCst);
        }
        let timeout = *self.0.mode.lock().unwrap() == "timeout";
        if timeout {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        self.go(line, id)
    }
    fn up(&self) -> Result<(), ArrError> {
        if *self.0.mode.lock().unwrap() == "net" {
            return Err(ArrError::Network("down".into()));
        }
        Ok(())
    }
    fn go(&self, line: String, id: i64) -> Result<i64, ArrError> {
        match *self.0.mode.lock().unwrap() {
            "net" | "timeout" => Err(ArrError::Network("down".into())),
            "refuse" => Err(ArrError::Http(400, "Path is invalid".into())),
            "gone" | "proxy" => Err(ArrError::NotFound),
            "busy" => Err(ArrError::Http(503, "overloaded".into())),
            "unfinished" => Err(ArrError::Unfinished("Staffel 2 noch nicht".into())),
            _ => {
                self.0.added.lock().unwrap().push(line);
                Ok(id)
            }
        }
    }
}
impl Fake {
    /// Where all files of a test lie; it goes with the test.
    fn folder(&self) -> std::path::PathBuf {
        self.root.join("files")
    }
    /// The service has just fetched the file `name` of the library.
    fn fetched(&self, title: i64, season: u32, name: &str) {
        self.files.lock().unwrap().push(FakeFile {
            title,
            season,
            path: self.folder().join(name),
            gone: false,
        });
    }
}
impl ArrConnector for Fake {
    fn connect(
        &self,
        _: &engine_domain::requests::ArrService,
        key: &str,
    ) -> Result<Box<dyn ArrApi>, ArrError> {
        assert_eq!(
            key, "radarr-secret-key-1234",
            "the stored key comes back decrypted"
        );
        Ok(Box::new(FakeApi(self.clone())))
    }
}

struct Tmdb;
impl DiscoverSource for Tmdb {
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async {
            Ok(vec![
                card(RequestKind::Movie, 603),
                card(RequestKind::Movie, 604),
            ])
        })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn poster(&self, _: &str) -> DFut<'_, Vec<u8>> {
        Box::pin(async { Ok(vec![1]) })
    }
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move {
            Ok(TitleDetail {
                card: card(kind, id),
                tvdb_id: (kind == RequestKind::Tv).then_some(371_980),
                anime: kind == RequestKind::Tv && id >= 900_000,
                facts: Default::default(),
                page: Default::default(),
                // Ids from 600000 on carry them the way the TMDB client hands them over.
                specials: (600_000..700_000).contains(&id).then_some(SeasonInfo {
                    number: 0,
                    episodes: 3,
                    total: 3,
                    air_date: None,
                }),
                // Ids from 700000 on carry specials (season 0) as TMDB lists them.
                seasons: (if (700_000..800_000).contains(&id) {
                    vec![SeasonInfo {
                        number: 0,
                        episodes: 3,
                        total: 3,
                        air_date: None,
                    }]
                } else {
                    vec![]
                })
                .into_iter()
                .chain([
                    SeasonInfo {
                        number: 1,
                        episodes: 2,
                        total: 2,
                        air_date: None,
                    },
                    SeasonInfo {
                        number: 2,
                        episodes: 2,
                        total: 2,
                        air_date: None,
                    },
                ])
                .collect(),
            })
        })
    }
}
fn card(kind: RequestKind, id: i64) -> DiscoverCard {
    DiscoverCard {
        kind,
        tmdb_id: id,
        title: format!("Title {id}"),
        year: Some(1999),
        poster: None,
        overview: None,
        rating: None,
        release_date: None,
    }
}

struct Rig {
    store: Store,
    svc: Requests,
    sink: Arc<Sink>,
    fake: Fake,
    now: Arc<Mutex<i64>>,
    admin: Actor,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.fake.root);
    }
}

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

fn rig() -> Rig {
    let store = Store::new();
    let sink = Arc::new(Sink::default());
    let fake = Fake {
        root: std::env::temp_dir().join(format!(
            "swiftly-service-{}",
            Id::from_bytes(rand::random())
        )),
        ..Fake::default()
    };
    *fake.mode.lock().unwrap() = "ok";
    let now = Arc::new(Mutex::new(1_000_000_000_i64));
    let clock = Arc::clone(&now);
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::clone(&sink) as Arc<dyn EventSink>,
        clock: Arc::new(move || *clock.lock().unwrap()),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(fake.clone()),
        discover: Some(Arc::new(Tmdb)),
    })
    .with_blocklist(Arc::new(store.clone()))
    .with_watchlist(Arc::new(store.clone()))
    .with_ratings(Arc::new(store.clone()))
    .with_cleanup(Arc::new(store.clone()))
    .with_released(engine_requests::Released {
        after_watching: true,
        with_files: true,
        delete_title: false,
    });
    Rig {
        store,
        svc,
        sink,
        fake,
        now,
        admin: Actor {
            id: id(1),
            admin: true,
        },
    }
}

/// Waits until an approved request has been sent (or held): `dispatch` waits for its turn.
async fn sent(r: &Rig, q: &engine_domain::requests::Request) -> engine_domain::requests::Request {
    r.svc.dispatch(q.id).await.unwrap()
}

fn radarr(r: &Rig) {
    r.svc
        .arr_create(
            &r.admin,
            ArrInput {
                kind: ArrKind::Radarr,
                name: "Radarr".into(),
                url: "http://192.168.1.5:7878".into(),
                api_key: Some("radarr-secret-key-1234".into()),
                profile_id: None,
                root_folder: None,
                is_4k: false,
                is_default: false,
                tags: vec![],
                series_type: None,
                minimum_availability: None,
                extras: Default::default(),
            },
        )
        .unwrap();
}

fn sonarr(r: &Rig) {
    r.svc
        .arr_create(
            &r.admin,
            ArrInput {
                kind: ArrKind::Sonarr,
                name: "Sonarr".into(),
                url: "http://192.168.1.5:8989".into(),
                api_key: Some("radarr-secret-key-1234".into()),
                profile_id: None,
                root_folder: None,
                is_4k: false,
                is_default: false,
                tags: vec![],
                series_type: None,
                minimum_availability: None,
                extras: Default::default(),
            },
        )
        .unwrap();
}

fn user(n: u8) -> Actor {
    Actor {
        id: id(n),
        admin: false,
    }
}

/// A raw `user` row with the actor's id (the repo itself picks random ids).
fn ensure_user(r: &Rig, a: &Actor) {
    let uid = a.id;
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, ?2, ?3, '{}', 0)",
                    rusqlite::params![uid.as_bytes().to_vec(), format!("user-{uid}"), policy],
                )
                .map(|_| ())
                .map_err(|e| EngineError::Io(e.to_string()))
        })
        .unwrap();
}

fn grant(r: &Rig, a: &Actor, f: impl FnOnce(&mut RequestRights)) {
    ensure_user(r, a);
    let mut rights = RequestRights::default();
    f(&mut rights);
    r.svc.set_rights(&r.admin, Some(a.id), &rights).unwrap();
}

fn movie_req(tmdb: i64) -> NewRequest {
    NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: tmdb,
        title: format!("Title {tmdb}"),
        ..NewRequest::default()
    }
}

fn tv_req(tmdb: i64, seasons: &[(u32, u32)]) -> NewRequest {
    NewRequest {
        kind: Some(RequestKind::Tv),
        tmdb_id: tmdb,
        tvdb_id: Some(371_980),
        title: "Severance".into(),
        seasons: seasons.to_vec(),
        ..NewRequest::default()
    }
}

/// Raw rows standing in for a finished scan (the scanner itself is covered in engine-scan).
fn lib_item(
    r: &Rig,
    kind: &str,
    key: &str,
    parent: Option<Id>,
    with_file: bool,
    refs: &[(&str, &str)],
) -> Id {
    let item = Id::from_bytes(rand::random());
    let (lib, dir) = (id(200), id(201));
    let (kind, key) = (kind.to_owned(), key.to_owned());
    let refs: Vec<(String, String)> = refs
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
    let (root, folder) = (r.fake.root.clone(), r.fake.folder());
    std::fs::create_dir_all(&folder).unwrap();
    if with_file {
        std::fs::write(folder.join(&key), "x").unwrap();
    }
    r.store
        .db()
        .write_blocking(move |tx| {
            let c = tx.conn();
            let (ib, lb, db) = (item.as_bytes().to_vec(), lib.as_bytes().to_vec(), dir.as_bytes().to_vec());
            c.execute("INSERT OR IGNORE INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'L','movies',?2,0,'idle')", rusqlite::params![lb, serde_json::json!([root]).to_string()]).unwrap();
            c.execute("INSERT OR IGNORE INTO dir(id,library_id,path,seen_at) VALUES (?1,?2,?3,0)", rusqlite::params![db, lb, folder.to_str().unwrap()]).unwrap();
            c.execute(
                "INSERT INTO item(id,library_id,kind,parent_id,logical_key,content_key,title,sort_title,confidence,added_at,modified_at) VALUES (?1,?2,?3,?4,?5,?5,?5,?5,'high',0,0)",
                rusqlite::params![ib, lb, kind, parent.map(|p| p.as_bytes().to_vec()), key],
            ).unwrap();
            for (p, e) in &refs {
                c.execute("INSERT INTO provider_ref(item_id,provider,external_id) VALUES (?1,?2,?3)", rusqlite::params![ib, p, e]).unwrap();
            }
            if with_file {
                c.execute(
                    "INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) VALUES (?1,?2,?3,1,1,'video',?4)",
                    rusqlite::params![Id::from_bytes(rand::random()).as_bytes().to_vec(), db, key, ib],
                ).unwrap();
            }
            Ok(())
        })
        .unwrap();
    item
}

fn add_movie(r: &Rig, tmdb: i64) {
    lib_item(
        r,
        "movie",
        &format!("m{tmdb}"),
        None,
        true,
        &[("tmdb", &tmdb.to_string())],
    );
    r.fake.fetched(tmdb, 0, &format!("m{tmdb}"));
}

fn add_episode(r: &Rig, series: Id, season: Id, key: &str, season_no: i64) {
    let ep = lib_item(r, "episode", key, Some(season), true, &[]);
    r.fake.fetched(371_980, season_no as u32, key);
    let _ = series;
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO episode(item_id,number,season_number) VALUES (?1,1,?2)",
                    rusqlite::params![ep.as_bytes().to_vec(), season_no],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
}

fn events(r: &Rig) -> usize {
    r.sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, Event::RequestChanged { .. }))
        .count()
}

// REQ-17
#[tokio::test]
async fn auto_approve_sends_to_radarr_and_the_rest_waits() {
    let r = rig();
    radarr(&r);
    let (maria, tom) = (user(2), user(3));
    grant(&r, &maria, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL)
    });
    let a = r.svc.create(&maria, movie_req(603)).unwrap();
    assert_eq!(a.state, RequestState::Approved);
    let sent = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(
        (sent.state, sent.arr_id),
        (RequestState::Processing, Some(42))
    );
    // The first connection is the default, and it supplies profile and folder from the service.
    assert_eq!(
        r.fake.added.lock().unwrap()[0],
        "movie 603 profile 4 folder /media"
    );
    let b = r.svc.create(&tom, movie_req(700)).unwrap();
    assert_eq!(b.state, RequestState::Pending);
    assert!(r.svc.dispatch(b.id).await.unwrap().arr_id.is_none());
    let approved = r.svc.approve(&r.admin, b.id).unwrap();
    assert_eq!(approved.state, RequestState::Approved);
    assert_eq!(r.svc.dispatch_approved().await.unwrap(), 1);
    assert!(events(&r) >= 4);
}

// REQ-18
#[test]
fn rights_are_checked() {
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| g.revoke(RequestPerm::REQUEST_ALL));
    assert!(matches!(
        r.svc.create(&u, movie_req(1)),
        Err(EngineError::Forbidden)
    ));
    let v = user(3);
    let mut n = movie_req(1);
    n.is_4k = true;
    assert!(matches!(r.svc.create(&v, n), Err(EngineError::Forbidden)));
    let mut n = movie_req(1);
    n.root_folder = Some("/x".into());
    assert!(
        matches!(r.svc.create(&v, n), Err(EngineError::Forbidden)),
        "advanced needs its right"
    );
    assert!(matches!(
        r.svc.set_rights(&v, None, &RequestRights::default()),
        Err(EngineError::Forbidden)
    ));
    assert!(r.svc.create(&v, movie_req(1)).is_ok());
}

// REQ-19
#[test]
fn quota_stops_the_next_request_and_a_manager_is_exempt() {
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| {
        g.quota_movies = Some(2);
        g.quota_days = 7;
    });
    let left = |a: &Actor| r.svc.quota_left(a).unwrap();
    assert_eq!((left(&u).movies, left(&u).series), (Some(2), None));
    r.svc.create(&u, movie_req(1)).unwrap();
    assert_eq!(left(&u).movies, Some(1));
    r.svc.create(&u, movie_req(2)).unwrap();
    assert_eq!(left(&u).movies, Some(0));
    assert!(matches!(
        r.svc.create(&u, movie_req(3)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            ..
        })
    ));
    *r.now.lock().unwrap() += 8 * 86_400_000;
    r.svc.create(&u, movie_req(3)).unwrap();
    let m = user(4);
    grant(&r, &m, |g| {
        g.quota_movies = Some(1);
        g.grant(RequestPerm::MANAGE_REQUESTS);
    });
    for t in 10..13 {
        r.svc.create(&m, movie_req(t)).unwrap();
    }
}

#[test]
fn a_declined_request_costs_nothing_and_the_wait_is_the_real_one() {
    let day = 86_400_000;
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| {
        g.quota_movies = Some(2);
        g.quota_days = 7;
    });
    let wait = |e: engine_domain::Result<engine_domain::requests::Request>| match e {
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            retry_after,
            ..
        }) => retry_after.map(|d| d.as_secs()),
        other => panic!("not refused: {other:?}"),
    };
    let no = r.svc.create(&u, movie_req(1)).unwrap();
    r.svc.create(&u, movie_req(2)).unwrap();
    *r.now.lock().unwrap() += 3 * day;
    // The oldest one is three days old: in four days it no longer counts.
    assert_eq!(wait(r.svc.create(&u, movie_req(3))), Some(4 * 86_400));
    // A "no" gives the place back, also once it is cleared away.
    r.svc.decline(&r.admin, no.id, None).unwrap();
    r.svc.delete(&u, no.id).unwrap();
    r.svc.create(&u, movie_req(3)).unwrap();
    assert!(r.svc.create(&u, movie_req(4)).is_err());
}

#[test]
fn more_seasons_in_an_edit_cost_the_season_limit() {
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| {
        g.quota_series = None;
        g.quota_seasons = Some(2);
    });
    let q = r.svc.create(&u, tv_req(10, &[(1, 2)])).unwrap();
    let with = |l: &[(u32, u32)]| EditRequest {
        seasons: Some(l.to_vec()),
        ..EditRequest::default()
    };
    assert!(matches!(
        r.svc.update(&u, q.id, with(&[(1, 2), (2, 2), (3, 2)])),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            ..
        })
    ));
    // Within the limit, and a swap costs nothing.
    r.svc.update(&u, q.id, with(&[(1, 2), (2, 2)])).unwrap();
    r.svc.update(&u, q.id, with(&[(2, 2), (3, 2)])).unwrap();
    // Three at once never fit: no waiting time is promised.
    let v = user(3);
    grant(&r, &v, |g| {
        g.quota_series = None;
        g.quota_seasons = Some(2);
    });
    assert!(matches!(
        r.svc.create(&v, tv_req(11, &[(1, 2), (2, 2), (3, 2)])),
        Err(EngineError::Refused {
            retry_after: None,
            ..
        })
    ));
    // Whoever manages requests has no limit here either.
    r.svc
        .update(&r.admin, q.id, with(&[(1, 2), (2, 2), (3, 2)]))
        .unwrap();
}

// REQ-20
#[test]
fn a_title_that_is_already_requested_returns_the_first_request() {
    let r = rig();
    let a = r.svc.create(&user(2), movie_req(5)).unwrap();
    let again = r.svc.create(&user(2), movie_req(5)).unwrap();
    assert_eq!(a.id, again.id);
    assert_eq!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .len(),
        1
    );
    // A series: only the seasons nobody asked for become a new request.
    let t1 = r.svc.create(&user(2), tv_req(9, &[(1, 2)])).unwrap();
    let t2 = r
        .svc
        .create(&user(2), tv_req(9, &[(1, 2), (2, 2)]))
        .unwrap();
    assert_ne!(t1.id, t2.id);
    assert_eq!(
        t2.seasons.iter().map(|s| s.season).collect::<Vec<_>>(),
        vec![2]
    );
}

// REQ-16
#[test]
fn users_see_only_their_own_requests() {
    let r = rig();
    let (a, b) = (user(2), user(3));
    // The default rights let everybody see requests; this user's view right is taken away.
    grant(&r, &b, |g| g.revoke(RequestPerm::REQUEST_VIEW));
    let ra = r.svc.create(&a, movie_req(1)).unwrap();
    let rb = r.svc.create(&b, movie_req(2)).unwrap();
    assert_eq!(r.svc.list(&b, RequestFilter::default()).unwrap().len(), 1);
    assert_eq!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .len(),
        2
    );
    assert!(matches!(r.svc.get(&b, ra.id), Err(EngineError::NotFound)));
    assert!(matches!(
        r.svc.approve(&b, ra.id),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.svc.decline(&b, ra.id, None),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.svc.delete(&b, ra.id),
        Err(EngineError::NotFound)
    ));
    // The owner can not approve their own request without the right.
    assert!(matches!(
        r.svc.approve(&b, rb.id),
        Err(EngineError::Forbidden)
    ));
    assert!(r.svc.get(&r.admin, ra.id).is_ok());
    let asks_all = RequestFilter {
        user: Some(a.id),
        ..RequestFilter::default()
    };
    assert_eq!(
        r.svc
            .list(&b, asks_all)
            .unwrap()
            .iter()
            .filter(|x| x.user_id == a.id)
            .count(),
        0
    );
}

// REQ-21
#[test]
fn decline_keeps_the_reason_and_delete_follows_the_state() {
    let r = rig();
    let u = user(2);
    let a = r.svc.create(&u, movie_req(1)).unwrap();
    let d = r
        .svc
        .decline(&r.admin, a.id, Some("not now".into()))
        .unwrap();
    assert_eq!(
        (d.state, d.error.as_deref()),
        (RequestState::Declined, Some("not now"))
    );
    r.svc.delete(&u, a.id).unwrap();
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL)
    });
    let b = r.svc.create(&u, movie_req(2)).unwrap();
    assert!(
        matches!(r.svc.delete(&u, b.id), Err(EngineError::Forbidden)),
        "approved: only managers delete"
    );
    r.svc.delete(&r.admin, b.id).unwrap();
}

/// "404" of a proxy whose Radarr is away is not Radarr's: the wish waits and goes out when it is back.
#[tokio::test]
async fn a_proxy_in_front_of_a_radarr_that_is_away_fails_nothing() {
    let r = rig();
    radarr(&r);
    let a = r.svc.create(&r.admin, movie_req(1)).unwrap();
    *r.fake.mode.lock().unwrap() = "proxy";
    let held = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(held.state, RequestState::Approved);
    let note = held.error.unwrap();
    assert!(
        note.ends_with("Es wird später noch mal versucht."),
        "{note}"
    );
    *r.fake.mode.lock().unwrap() = "ok";
    *r.now.lock().unwrap() += 31_000;
    let sent = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(sent.state, RequestState::Processing);
    // Radarr is well and says so: it is about this title.
    let b = r.svc.create(&r.admin, movie_req(2)).unwrap();
    *r.fake.mode.lock().unwrap() = "gone";
    let failed = r.svc.dispatch(b.id).await.unwrap();
    assert_eq!(failed.state, RequestState::Failed);
}

// REQ-22
#[tokio::test]
async fn an_unreachable_arr_waits_and_a_refusal_fails_until_retried() {
    let r = rig();
    radarr(&r);
    let u = user(2);
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL)
    });
    let a = r.svc.create(&u, movie_req(1)).unwrap();
    *r.fake.mode.lock().unwrap() = "net";
    let held = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(held.state, RequestState::Approved);
    // The person who asked reads it: a sentence, without the words of the transport ("down").
    let note = held.error.unwrap();
    assert!(
        note.ends_with("nicht erreichbar. Es wird später noch mal versucht."),
        "{note}"
    );
    // The service is in its backoff: no new try yet.
    *r.fake.mode.lock().unwrap() = "refuse";
    assert_eq!(
        r.svc.dispatch(a.id).await.unwrap().state,
        RequestState::Approved
    );
    *r.now.lock().unwrap() += 31_000;
    let failed = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(failed.state, RequestState::Failed);
    assert_eq!(
        failed.error.as_deref(),
        Some("Radarr hat die Anfrage abgelehnt (Fehler 400): Path is invalid")
    );
    assert!(matches!(r.svc.retry(&u, a.id), Err(EngineError::Forbidden)));
    *r.fake.mode.lock().unwrap() = "ok";
    assert_eq!(
        r.svc.retry(&r.admin, a.id).unwrap().state,
        RequestState::Approved
    );
    assert_eq!(
        r.svc.dispatch(a.id).await.unwrap().state,
        RequestState::Processing
    );
}

#[tokio::test]
async fn without_a_connection_the_request_stays_approved_with_a_note() {
    let r = rig();
    let a = r.svc.create(&r.admin, movie_req(1)).unwrap();
    let held = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(held.state, RequestState::Approved);
    assert_eq!(
        held.error.as_deref(),
        Some("Es ist kein Radarr verbunden. Ein Admin muss es in den Einstellungen eintragen.")
    );
}

// REQ-11, REQ-12
#[test]
fn the_api_key_is_masked_and_encrypted_at_rest() {
    let r = rig();
    radarr(&r);
    let list = r.svc.arr_list(&r.admin).unwrap();
    assert_eq!(list[0].api_key, "****1234");
    assert!(
        !serde_json::to_string(&list)
            .unwrap()
            .contains("radarr-secret")
    );
    assert!(matches!(
        r.svc.arr_list(&user(2)),
        Err(EngineError::Forbidden)
    ));
    // Saving the masked value back keeps the stored key.
    let id = list[0].id.parse::<Id>().unwrap();
    let mut input = ArrInput {
        kind: ArrKind::Radarr,
        name: "Renamed".into(),
        url: "http://192.168.1.5:7878/".into(),
        api_key: Some(list[0].api_key.clone()),
        profile_id: Some(4),
        root_folder: None,
        is_4k: false,
        is_default: true,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: Default::default(),
    };
    let after = r.svc.arr_update(&r.admin, id, input.clone()).unwrap();
    assert_eq!(
        (after.name.as_str(), after.api_key.as_str()),
        ("Renamed", "****1234")
    );
    input.url = "http://169.254.169.254/".into();
    assert!(r.svc.arr_update(&r.admin, id, input).is_err());
    let raw: Vec<u8> = r
        .store
        .db()
        .read_blocking(|c| {
            Ok(
                c.query_row("SELECT api_key_enc FROM arr_service", [], |row| row.get(0))
                    .unwrap(),
            )
        })
        .unwrap();
    assert!(!raw.windows(12).any(|w| w == b"radarr-secre"));
    assert!(!raw.is_empty());
}

// REQ-13
#[test]
fn a_request_turns_available_when_the_file_appears() {
    let r = rig();
    let a = r.svc.create(&r.admin, movie_req(603)).unwrap();
    assert_eq!(a.state, RequestState::Approved);
    assert_eq!(r.svc.evaluate_open().unwrap(), 0);
    let before = events(&r);
    add_movie(&r, 603);
    assert_eq!(r.svc.evaluate_open().unwrap(), 1);
    assert_eq!(
        r.svc.get(&r.admin, a.id).unwrap().state,
        RequestState::Available
    );
    assert_eq!(events(&r), before + 1);
    // A title that is already in the library is available at once.
    let b = r.svc.create(&r.admin, movie_req(603)).unwrap();
    assert_eq!(b.id, a.id);
    add_movie(&r, 800);
    assert_eq!(
        r.svc.create(&r.admin, movie_req(800)).unwrap().state,
        RequestState::Available
    );
}

/// A series of the library with one episode in each of `seasons`.
fn series_with(r: &Rig, tmdb: i64, seasons: &[i64]) -> Id {
    let key = format!("tv{tmdb}");
    let series = lib_item(
        r,
        "series",
        &key,
        None,
        false,
        &[("tmdb", &tmdb.to_string())],
    );
    for n in seasons {
        let s = lib_item(
            r,
            "season",
            &format!("{key}-s{n}"),
            Some(series),
            false,
            &[],
        );
        add_episode(r, series, s, &format!("{key}-s{n}e1"), *n);
    }
    series
}

#[tokio::test]
async fn a_show_that_is_partly_here_still_goes_to_sonarr() {
    let r = rig();
    sonarr(&r);
    series_with(&r, 10, &[1]);
    // One of two episodes of season 1 is here, season 2 is missing.
    let q = r
        .svc
        .create(&user(2), tv_req(10, &[(1, 2), (2, 2)]))
        .unwrap();
    let ok = r.svc.approve(&r.admin, q.id).unwrap();
    assert_eq!(ok.state, RequestState::Approved);
    // A scan in between changes nothing about that.
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.svc.dispatch_approved().await.unwrap(), 1);
    assert_eq!(
        *r.fake.added.lock().unwrap(),
        vec!["series 371980 seasons [1, 2]"]
    );
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(
        (got.state, got.arr_id),
        (RequestState::PartiallyAvailable, Some(9))
    );
}

#[test]
fn a_whole_show_is_asked_for_without_the_seasons_that_are_here() {
    let r = rig();
    series_with(&r, 10, &[1, 2]);
    // Season 1 is complete (1 of 1), season 2 has 1 of 2, season 3 nothing.
    let q = r
        .svc
        .create(&user(2), tv_req(10, &[(1, 1), (2, 2), (3, 2)]))
        .unwrap();
    assert_eq!(seasons_of(&q), vec![2, 3]);
    // Only what is here: the answer is "available", as for a film.
    let q = r.svc.create(&r.admin, tv_req(10, &[(1, 1)])).unwrap();
    assert_eq!(q.state, RequestState::Available);
}

#[tokio::test]
async fn a_refused_show_that_is_partly_here_stays_failed_and_can_be_tried_again() {
    let r = rig();
    sonarr(&r);
    series_with(&r, 10, &[1]);
    *r.fake.mode.lock().unwrap() = "refuse";
    let q = r
        .svc
        .create(&r.admin, tv_req(10, &[(1, 2), (2, 2)]))
        .unwrap();
    assert_eq!(
        r.svc.dispatch(q.id).await.unwrap().state,
        RequestState::Failed
    );
    r.svc.evaluate_open().unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Failed
    );
    *r.fake.mode.lock().unwrap() = "ok";
    r.svc.retry(&r.admin, q.id).unwrap();
    let got = r.svc.dispatch(q.id).await.unwrap();
    assert_eq!(got.state, RequestState::PartiallyAvailable);
    assert_eq!(r.fake.added.lock().unwrap().len(), 1);
}

/// Everything leaves the library, as after a scan that no longer finds the files.
fn empty_library(r: &Rig) {
    r.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute("UPDATE file SET missing_since = 1", [])
                .unwrap();
            tx.conn()
                .execute("UPDATE item SET missing_since = 1", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_film_that_left_the_library_can_be_asked_for_again() {
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| g.quota_movies = Some(1));
    let old = r.svc.create(&u, movie_req(603)).unwrap();
    // Radarr said "imported", the scan has not seen the file yet: the request stands.
    assert_eq!(r.svc.hook_movie_imported(603).unwrap(), 0, "still pending");
    r.svc.approve(&r.admin, old.id).unwrap();
    assert_eq!(r.svc.hook_movie_imported(603).unwrap(), 1);
    assert_eq!(r.svc.create(&r.admin, movie_req(603)).unwrap().id, old.id);
    // The file came and went.
    add_movie(&r, 603);
    *r.now.lock().unwrap() += 2 * 3_600_000;
    assert_eq!(r.svc.create(&r.admin, movie_req(603)).unwrap().id, old.id);
    empty_library(&r);
    let new = r.svc.create(&r.admin, movie_req(603)).unwrap();
    assert_ne!(new.id, old.id);
    assert_eq!(new.state, RequestState::Approved);
    // The first person's limit does not come back by that.
    assert!(matches!(
        r.svc.create(&u, movie_req(604)),
        Err(EngineError::Refused { .. })
    ));
}

#[tokio::test]
async fn a_season_that_left_the_library_is_open_again_and_the_others_stay() {
    let r = rig();
    series_with(&r, 10, &[1]);
    let old = r
        .svc
        .create(&r.admin, tv_req(10, &[(1, 2), (2, 2)]))
        .unwrap();
    // The second episode of season 1 arrives.
    r.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "UPDATE request_season SET episodes = 1 WHERE season = 1",
                    [],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    r.svc.evaluate_open().unwrap();
    let old = r.svc.get(&r.admin, old.id).unwrap();
    assert_eq!(old.seasons[0].state, RequestState::Available);
    *r.now.lock().unwrap() += 2 * 3_600_000;
    empty_library(&r);
    let d = r.svc.detail(&r.admin, RequestKind::Tv, 10).await.unwrap();
    let of = |n: u32| d.season_status.iter().find(|s| s.season == n).unwrap();
    assert_eq!(
        serde_json::to_value(of(1).status).unwrap(),
        serde_json::json!("none")
    );
    assert_eq!(
        serde_json::to_value(of(2).status).unwrap(),
        serde_json::json!("requested")
    );
    let new = r.svc.create(&r.admin, tv_req(10, &[(1, 1)])).unwrap();
    assert_ne!(new.id, old.id);
    assert_eq!(seasons_of(&new), vec![1]);
    assert_eq!(seasons_of(&r.svc.get(&r.admin, old.id).unwrap()), vec![2]);
}

/// The library has season 1 where this person may not look: nothing of the answer tells it from a season that is not here.
#[tokio::test]
async fn a_series_in_a_closed_library_has_every_season_to_ask_for() {
    let r = rig();
    series_with(&r, 10, &[1]);
    // Somebody else's request that is fulfilled would tell it, too.
    let q = r.svc.create(&r.admin, tv_req(10, &[(1, 1)])).unwrap();
    assert_eq!(q.state, RequestState::Available);
    let read = async |closed: bool| {
        let d = r
            .svc
            .detail_for(&user(3), RequestKind::Tv, 10, closed)
            .await
            .unwrap();
        let v = serde_json::to_value(&d).unwrap();
        let of = |k: &str| v["seasonStatus"][0][k].clone();
        (
            v["inLibrary"] == true,
            d.seasons_have.len(),
            v["request"].clone(),
            of("status"),
            of("have"),
        )
    };
    let json = |v: &str, n: i64| (serde_json::json!(v), serde_json::json!(n));
    let ((yes, one), (no, zero)) = (json("partial", 1), json("none", 0));
    // Who may see every request sees this one while the library is open to them.
    let shown = serde_json::json!({"id": q.id.to_string(), "state": "available"});
    assert_eq!(read(false).await, (true, 1, shown, yes, one));
    let none = serde_json::Value::Null;
    assert_eq!(read(true).await, (false, 0, none, no, zero));
}

/// Season 1 came and went while season 2 is still on its way: 1 is open at once, and 2 can still finish the request.
#[tokio::test]
async fn a_season_that_went_while_another_one_loads_holds_nothing_up() {
    let r = rig();
    let old = r
        .svc
        .create(&r.admin, tv_req(10, &[(1, 1), (2, 1)]))
        .unwrap();
    series_with(&r, 10, &[1]);
    r.svc.evaluate_open().unwrap();
    empty_library(&r);
    // The download of season 2 moves on: the request was changed just now.
    let now = *r.now.lock().unwrap();
    engine_domain::requests::RequestRepo::set_progress(&r.store, old.id, Some(40), now).unwrap();
    let d = r.svc.detail(&r.admin, RequestKind::Tv, 10).await.unwrap();
    let of = |n: u32| d.season_status.iter().find(|s| s.season == n).unwrap();
    assert_eq!((of(1).asked, of(2).asked), (false, true));
    // The list keeps what was asked for.
    assert_eq!(seasons_of(&r.svc.get(&r.admin, old.id).unwrap()), [1, 2]);
    r.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "UPDATE request SET state = 'partially_available', arr_id = 1",
                    [],
                )
                .unwrap();
            tx.conn()
                .execute("UPDATE episode SET season_number = 2", [])
                .unwrap();
            tx.conn()
                .execute("UPDATE item SET missing_since = NULL", [])
                .unwrap();
            tx.conn()
                .execute("UPDATE file SET missing_since = NULL", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
    picture(&r, 1920, 1080);
    r.svc.evaluate_open().unwrap();
    let old = r.svc.get(&r.admin, old.id).unwrap();
    assert_eq!(old.state, RequestState::Available);
}

#[test]
fn a_season_somebody_else_asks_for_again_still_counts_for_the_first_one() {
    for (limit, fits) in [(2, false), (3, true)] {
        let r = rig();
        let u = user(2);
        grant(&r, &u, |g| {
            g.quota_series = None;
            g.quota_seasons = Some(limit);
        });
        let old = r.svc.create(&u, tv_req(10, &[(1, 1), (2, 1)])).unwrap();
        series_with(&r, 10, &[1]);
        r.svc.evaluate_open().unwrap();
        *r.now.lock().unwrap() += 2 * 3_600_000;
        empty_library(&r);
        r.svc.create(&r.admin, tv_req(10, &[(1, 1)])).unwrap();
        let old = r.svc.get(&r.admin, old.id).unwrap();
        assert_eq!(seasons_of(&old), vec![2]);
        let next = r.svc.create(&u, tv_req(11, &[(1, 1)]));
        assert_eq!(next.is_ok(), fits, "limit {limit}");
    }
}

/// The size of the picture of every file the library holds.
fn picture(r: &Rig, width: i64, height: i64) {
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR REPLACE INTO media_stream(file_id,idx,kind,width,height) SELECT id,0,'video',?1,?2 FROM file",
                    rusqlite::params![width, height],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_request_for_4k_waits_for_a_4k_file() {
    let r = rig();
    add_movie(&r, 603);
    series_with(&r, 10, &[1]);
    picture(&r, 1920, 1080);
    let film = r
        .svc
        .create(
            &r.admin,
            NewRequest {
                is_4k: true,
                ..movie_req(603)
            },
        )
        .unwrap();
    let show = r
        .svc
        .create(
            &r.admin,
            NewRequest {
                is_4k: true,
                ..tv_req(10, &[(1, 1)])
            },
        )
        .unwrap();
    // The HD files answer neither, and an import may have been the HD version.
    assert_eq!(film.state, RequestState::Approved);
    assert_eq!(show.state, RequestState::Approved);
    assert_eq!(r.svc.hook_movie_imported(603).unwrap(), 0);
    // A wide film in 4K is not 2160 lines high.
    picture(&r, 3840, 1600);
    assert_eq!(r.svc.evaluate_open().unwrap(), 2);
    for q in [film.id, show.id] {
        assert_eq!(
            r.svc.get(&r.admin, q).unwrap().state,
            RequestState::Available
        );
    }
}

fn uhd_service(r: &Rig, kind: ArrKind) {
    let input = ArrInput {
        kind,
        name: "4K".into(),
        url: "http://192.168.1.6:8989".into(),
        api_key: Some("another-secret-key-1234".into()),
        profile_id: None,
        root_folder: None,
        is_4k: true,
        is_default: true,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: Default::default(),
    };
    r.svc.arr_create(&r.admin, input).unwrap();
}

#[tokio::test]
async fn with_a_4k_sonarr_a_season_in_4k_is_not_the_hd_one_but_what_was_done_stays_done() {
    let r = rig();
    sonarr(&r);
    let old = r
        .svc
        .create(&r.admin, tv_req(10, &[(1, 1), (2, 1)]))
        .unwrap();
    r.svc.dispatch(old.id).await.unwrap();
    let show = series_with(&r, 10, &[1]);
    series_with(&r, 11, &[1]);
    picture(&r, 3840, 2160);
    r.svc.evaluate_open().unwrap();
    let state = |id| r.svc.get(&r.admin, id).unwrap().state;
    assert_eq!(state(old.id), RequestState::PartiallyAvailable);

    uhd_service(&r, ArrKind::Sonarr);
    let new = r.svc.create(&r.admin, tv_req(11, &[(1, 1)])).unwrap();
    assert_eq!(new.state, RequestState::Approved);
    // Season 1 was fulfilled by the 4K file; season 2 comes in HD.
    let s2 = lib_item(&r, "season", "tv10-s2", Some(show), false, &[]);
    add_episode(&r, show, s2, "tv10-s2e1", 2);
    r.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "INSERT INTO media_stream(file_id,idx,kind,width,height) SELECT id,0,'video',1920,1080 FROM file \
                     WHERE id NOT IN (SELECT file_id FROM media_stream)",
                    [],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    r.svc.evaluate_open().unwrap();
    assert_eq!(state(old.id), RequestState::Available);
    assert_eq!(state(new.id), RequestState::Approved);
}

#[tokio::test]
async fn a_film_only_in_4k_is_here_and_can_still_be_asked_for_in_hd() {
    let r = rig();
    radarr(&r);
    add_movie(&r, 603);
    picture(&r, 3840, 1600);
    let detail = async || {
        let d = r.svc.detail(&r.admin, RequestKind::Movie, 603).await;
        serde_json::to_value(d.unwrap()).unwrap()
    };
    assert!(detail().await.get("only4k").is_none());
    uhd_service(&r, ArrKind::Radarr);
    let d = detail().await;
    assert!(d["inLibrary"] == true && d["only4k"] == true);
    picture(&r, 1920, 1080);
    assert!(detail().await.get("only4k").is_none());
}

#[tokio::test]
async fn a_4k_server_alone_does_not_split_the_versions() {
    let r = rig();
    uhd_service(&r, ArrKind::Radarr);
    // One for shows does not count for films.
    sonarr(&r);
    add_movie(&r, 603);
    picture(&r, 3840, 1600);
    let q = r.svc.create(&r.admin, movie_req(603)).unwrap();
    assert_eq!(q.state, RequestState::Available);
    let d = r.svc.detail(&r.admin, RequestKind::Movie, 603).await;
    assert!(
        serde_json::to_value(d.unwrap())
            .unwrap()
            .get("only4k")
            .is_none()
    );
}

#[tokio::test]
async fn asking_for_another_season_leaves_what_was_fulfilled_in_the_list() {
    let r = rig();
    sonarr(&r);
    series_with(&r, 10, &[1, 2]);
    picture(&r, 3840, 2160);
    let old = r
        .svc
        .create(&r.admin, tv_req(10, &[(1, 1), (2, 1)]))
        .unwrap();
    assert_eq!(old.state, RequestState::Available);
    uhd_service(&r, ArrKind::Sonarr);
    *r.now.lock().unwrap() += 2 * 3_600_000;
    let third = r.svc.create(&r.admin, tv_req(10, &[(3, 1)])).unwrap();
    assert_eq!(seasons_of(&third), vec![3]);
    let kept = r.svc.get(&r.admin, old.id).unwrap();
    assert_eq!(seasons_of(&kept), vec![1, 2]);
    // Only the season that is asked for again moves on.
    let first = r.svc.create(&r.admin, tv_req(10, &[(1, 1)])).unwrap();
    assert_eq!(seasons_of(&first), vec![1]);
    let kept = r.svc.get(&r.admin, old.id).unwrap();
    assert_eq!(seasons_of(&kept), vec![2]);
}

// REQ-14, REQ-15
#[tokio::test]
async fn a_series_is_partially_available_per_season() {
    let r = rig();
    sonarr(&r);
    // Season 1 has 2 aired episodes, season 2 has 2 (the third one is not aired and not counted).
    let q = r
        .svc
        .create(&r.admin, tv_req(95_396, &[(1, 2), (2, 2)]))
        .unwrap();
    // Sonarr has it: a request that was never sent stays "approved" until it is.
    r.svc.dispatch(q.id).await.unwrap();
    let series = lib_item(
        &r,
        "series",
        "sev",
        None,
        false,
        &[("tmdb", "95396"), ("tvdb", "371980")],
    );
    let s1 = lib_item(&r, "season", "sev-s1", Some(series), false, &[]);
    let s2 = lib_item(&r, "season", "sev-s2", Some(series), false, &[]);
    add_episode(&r, series, s1, "s1e1", 1);
    assert_eq!(r.svc.evaluate_open().unwrap(), 1);
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(got.state, RequestState::PartiallyAvailable);
    assert_eq!(
        got.seasons[0].state,
        RequestState::PartiallyAvailable,
        "1 of 2 aired episodes"
    );
    // Season 1 completes, season 2 has one of two.
    let ep = lib_item(&r, "episode", "s1e2", Some(s1), true, &[]);
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO episode(item_id,number,season_number) VALUES (?1,2,1)",
                    rusqlite::params![ep.as_bytes().to_vec()],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    add_episode(&r, series, s2, "s2e1", 2);
    r.svc.evaluate_open().unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(got.state, RequestState::PartiallyAvailable);
    assert_eq!(
        got.seasons.iter().map(|s| s.state).collect::<Vec<_>>(),
        vec![RequestState::Available, RequestState::PartiallyAvailable]
    );
    // Season 2 completes: everything is available.
    let ep = lib_item(&r, "episode", "s2e2", Some(s2), true, &[]);
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO episode(item_id,number,season_number) VALUES (?1,2,2)",
                    rusqlite::params![ep.as_bytes().to_vec()],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    r.svc.evaluate_open().unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Available
    );
}

/// One file with the episodes `from` to `to` of season 1.
fn season_1_file(r: &Rig, season: Id, key: &str, from: i64, to: Option<i64>) {
    let ep = lib_item(r, "episode", key, Some(season), true, &[]);
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO episode(item_id,number,end_number,season_number) VALUES (?1,?2,?3,1)",
                    rusqlite::params![ep.as_bytes().to_vec(), from, to],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
}

/// How many episodes of season 1 the library has.
fn season_1_count(r: &Rig, tmdb: i64) -> u32 {
    use engine_domain::requests::AvailabilityRepo;
    let have = r.store.series_seasons(Some(tmdb), None).unwrap().unwrap();
    have.iter()
        .find(|h| h.season == 1)
        .map_or(0, |h| h.episodes)
}

// HD and 4K in folders of their own: the same two episodes twice are not four.
#[test]
fn a_show_in_two_libraries_counts_each_episode_once() {
    let r = rig();
    for copy in ["hd", "uhd"] {
        let show = lib_item(&r, "series", copy, None, false, &[("tmdb", "10")]);
        let key = |k: &str| format!("{copy}-{k}");
        let season = lib_item(&r, "season", &key("s1"), Some(show), false, &[]);
        season_1_file(&r, season, &key("e1"), 1, None);
        season_1_file(&r, season, &key("e2"), 2, None);
    }
    assert_eq!(season_1_count(&r, 10), 2);
}

#[test]
fn a_file_with_two_episodes_counts_as_two() {
    let r = rig();
    let show = lib_item(&r, "series", "show", None, false, &[("tmdb", "10")]);
    let season = lib_item(&r, "season", "s1", Some(show), false, &[]);
    season_1_file(&r, season, "e1e2", 1, Some(2));
    season_1_file(&r, season, "e3", 3, None);
    assert_eq!(season_1_count(&r, 10), 3);
}

#[tokio::test]
async fn a_series_goes_to_sonarr_with_its_tvdb_id_and_seasons_and_progress_follows() {
    let r = rig();
    sonarr(&r);
    let q = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Tv,
            95_396,
            Some(vec![2]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(sent(&r, &q).await.state, RequestState::Processing);
    assert_eq!(
        r.fake.added.lock().unwrap().as_slice(),
        ["series 371980 seasons [2]"]
    );
    assert!(r.svc.has_downloads().unwrap());
    *r.fake.queue.lock().unwrap() = vec![QueueItem {
        arr_id: 9,
        tmdb_id: None,
        tvdb_id: Some(371_980),
        progress: 40,
        ..Default::default()
    }];
    assert_eq!(r.svc.poll_queue().await.unwrap(), 1);
    assert_eq!(r.svc.get(&r.admin, q.id).unwrap().progress, Some(40));
    assert_eq!(r.svc.poll_queue().await.unwrap(), 0, "no change, no event");
    assert!(matches!(
        r.svc
            .request_title(
                &r.admin,
                RequestKind::Tv,
                95_396,
                Some(vec![7]),
                NewRequest::default()
            )
            .await,
        Err(EngineError::Invalid { .. })
    ));
}

// REQ-23
#[tokio::test]
async fn discover_marks_what_is_in_the_library_or_requested() {
    let r = rig();
    add_movie(&r, 603);
    r.svc.create(&user(2), movie_req(604)).unwrap();
    let hits = r.svc.search(&user(3), "matrix", 1).await.unwrap();
    assert!(hits[0].in_library && hits[0].request.is_none());
    assert!(!hits[1].in_library);
    assert_eq!(
        hits[1].request.as_ref().unwrap().state,
        RequestState::Pending
    );
    assert!(r.svc.search(&user(3), "  ", 1).await.is_err());
    let d = r.svc.detail(&user(3), RequestKind::Tv, 1).await.unwrap();
    assert_eq!(d.detail.seasons.len(), 2);
    assert_eq!(serde_json::to_value(&d).unwrap()["card"]["tmdbId"], 1);
}

// Hardening of the request flow (security audit M7).

#[tokio::test]
async fn backoff_doubles_to_a_cap_and_a_503_is_a_hold_not_a_failure() {
    let r = rig();
    radarr(&r);
    let u = user(2);
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL)
    });
    let a = r.svc.create(&u, movie_req(1)).unwrap();
    *r.fake.mode.lock().unwrap() = "busy";
    let held = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(held.state, RequestState::Approved, "5xx is no refusal");
    // Backoff 30 s: nothing is sent before, and the request is not touched.
    *r.fake.mode.lock().unwrap() = "ok";
    r.svc.dispatch(a.id).await.unwrap();
    assert!(r.fake.added.lock().unwrap().is_empty());
    *r.now.lock().unwrap() += 29_000;
    r.svc.dispatch(a.id).await.unwrap();
    assert!(r.fake.added.lock().unwrap().is_empty());
    *r.now.lock().unwrap() += 2_000;
    assert_eq!(
        r.svc.dispatch(a.id).await.unwrap().state,
        RequestState::Processing
    );
}

#[tokio::test]
async fn a_late_poll_never_undoes_a_decision() {
    let r = rig();
    radarr(&r);
    let u = user(2);
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL)
    });
    let a = r.svc.create(&u, movie_req(1)).unwrap();
    assert_eq!(
        r.svc.dispatch(a.id).await.unwrap().state,
        RequestState::Processing
    );
    // A manager deletes... no: declines is impossible here, so use the repo for a state change
    // that happens between the poll's read and its write.
    use engine_domain::requests::RequestRepo;
    let mut stale = r.store.get(a.id).unwrap();
    let mut newer = stale.clone();
    newer.state = RequestState::Available;
    newer.progress = None;
    r.store
        .update_if_state(&newer, RequestState::Processing)
        .unwrap();
    // The stale copy loses the compare-and-set.
    stale.progress = Some(50);
    assert!(
        !r.store
            .update_if_state(&stale, RequestState::Processing)
            .unwrap()
    );
    // And a progress write only touches a downloading request.
    assert!(!r.store.set_progress(a.id, Some(70), 5).unwrap());
    assert_eq!(r.store.get(a.id).unwrap().state, RequestState::Available);
    assert_eq!(r.store.get(a.id).unwrap().progress, None);
}

#[test]
fn two_requests_for_one_movie_become_one() {
    use engine_domain::requests::RequestRepo;
    let r = rig();
    let u = user(2);
    let first = r.svc.create(&u, movie_req(7)).unwrap();
    // A second row for the same title is refused by the store itself.
    let mut dup = first.clone();
    dup.id = id(99);
    assert_eq!(
        r.store.insert_unique(&dup).unwrap().map(|o| o.id),
        Some(first.id)
    );
    assert_eq!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_root_folder_must_exist_on_the_service_and_choices_are_capped() {
    let r = rig();
    radarr(&r);
    let u = user(2);
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL);
        g.grant(RequestPerm::REQUEST_ADVANCED);
    });
    let mut bad = movie_req(1);
    bad.root_folder = Some("/etc".into());
    let a = r.svc.create(&u, bad).unwrap();
    let after = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(after.state, RequestState::Failed);
    assert!(r.fake.added.lock().unwrap().is_empty());
    // A known folder passes.
    let mut good = movie_req(2);
    good.root_folder = Some("/media".into());
    let b = r.svc.create(&u, good).unwrap();
    assert_eq!(
        r.svc.dispatch(b.id).await.unwrap().state,
        RequestState::Processing
    );
    let mut long = movie_req(3);
    long.root_folder = Some("x".repeat(513));
    assert!(r.svc.create(&u, long).is_err());
    let mut many = movie_req(4);
    many.tags = (0..21).collect();
    assert!(r.svc.create(&u, many).is_err());
}

/// Seen on a real page: "Grund: not found".
#[tokio::test]
async fn the_reason_of_a_failed_request_is_a_sentence_for_people() {
    let r = rig();
    radarr(&r);
    let a = r.svc.create(&r.admin, movie_req(1)).unwrap();
    if a.state == RequestState::Pending {
        r.svc.approve(&r.admin, a.id).unwrap();
    }
    *r.fake.mode.lock().unwrap() = "gone";
    let failed = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(failed.state, RequestState::Failed);
    assert_eq!(
        failed.error.as_deref(),
        Some("Unter dieser Adresse antwortet kein Radarr oder Sonarr.")
    );
}

#[tokio::test]
async fn a_requester_sees_a_short_error_and_a_manager_the_detail() {
    let r = rig();
    radarr(&r);
    let u = user(2);
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_ALL | RequestPerm::AUTO_APPROVE_4K_ALL)
    });
    let a = r.svc.create(&u, movie_req(1)).unwrap();
    *r.fake.mode.lock().unwrap() = "refuse";
    r.svc.dispatch(a.id).await.unwrap();
    let own = r.svc.get(&u, a.id).unwrap();
    assert_eq!(own.state, RequestState::Failed);
    let text = own.error.unwrap();
    assert!(!text.contains("Path is invalid") && !text.contains("192.168"));
    assert!(
        r.svc
            .get(&r.admin, a.id)
            .unwrap()
            .error
            .unwrap()
            .contains("Path is invalid")
    );
    let listed = r.svc.list(&u, RequestFilter::default()).unwrap();
    assert!(!listed[0].error.clone().unwrap().contains("Path is invalid"));
}

#[tokio::test]
async fn discover_cards_do_not_leak_other_users_request_ids() {
    let r = rig();
    let owner = user(2);
    let other = user(3);
    // Without the view right a user does not learn other people's request ids.
    grant(&r, &other, |g| g.revoke(RequestPerm::REQUEST_VIEW));
    let made = r.svc.create(&owner, movie_req(603)).unwrap();
    let seen = |a: Actor| {
        let svc = r.svc.clone();
        async move { svc.search(&a, "matrix", 1).await.unwrap() }
    };
    let mine = seen(owner).await;
    assert_eq!(
        mine[0].request.as_ref().unwrap().id.as_deref(),
        Some(made.id.to_string().as_str())
    );
    let theirs = seen(other).await;
    let req = theirs[0].request.as_ref().unwrap();
    assert_eq!(req.state, RequestState::Pending);
    assert_eq!(req.id, None);
    assert!(
        !serde_json::to_string(&theirs[0])
            .unwrap()
            .contains(&made.id.to_string())
    );
    assert!(
        seen(r.admin).await[0]
            .request
            .as_ref()
            .unwrap()
            .id
            .is_some()
    );
}

#[test]
fn nobody_has_a_limit_until_an_admin_sets_one() {
    let r = rig();
    let u = user(2);
    let d = r.svc.quota_defaults().unwrap();
    assert_eq!((d.movies, d.series, d.seasons), (None, None, None));
    for i in 0..12 {
        r.svc.create(&u, movie_req(100 + i)).unwrap();
    }
    for i in 0..6 {
        r.svc.create(&u, tv_req(300 + i, &[(1, 2)])).unwrap();
    }
    r.svc
        .set_quota_defaults(
            &r.admin,
            QuotaDefaults {
                movies: Some(12),
                ..QuotaDefaults::default()
            },
        )
        .unwrap();
    assert!(matches!(
        r.svc.create(&u, movie_req(200)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            ..
        })
    ));
}

#[test]
fn rights_need_a_real_user_and_go_with_the_user() {
    use engine_domain::UserRepo;
    let r = rig();
    let ghost = user(77);
    let rights = RequestRights::default();
    assert!(matches!(
        r.svc.set_rights(&r.admin, Some(ghost.id), &rights),
        Err(EngineError::NotFound)
    ));
    grant(&r, &ghost, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    assert!(r.svc.rights(&ghost).unwrap().manage());
    r.store.delete(ghost.id).unwrap();
    assert!(
        !r.svc.rights(&ghost).unwrap().manage(),
        "back to the default"
    );
}

#[tokio::test]
async fn discover_is_cached_for_a_minute_and_limited_per_user() {
    let r = rig();
    let u = user(2);
    for _ in 0..engine_requests::CALLS_PER_MINUTE {
        r.svc.search(&u, "matrix", 1).await.unwrap();
    }
    let e = r.svc.search(&u, "matrix", 1).await.unwrap_err();
    assert!(matches!(e, EngineError::Busy { .. }));
    // Another user is not affected, and the minute passes.
    r.svc.search(&user(3), "matrix", 1).await.unwrap();
    *r.now.lock().unwrap() += 61_000;
    r.svc.search(&u, "matrix", 1).await.unwrap();
}

/// Answers in the language it is set to, like TMDB behind the server's settings.
#[derive(Clone, Default)]
struct Speaks(Arc<Mutex<&'static str>>);
impl Speaks {
    fn card(&self) -> DiscoverCard {
        DiscoverCard {
            title: match *self.0.lock().unwrap() {
                "en" => "Home Alone".into(),
                _ => "Kevin – Allein zu Haus".into(),
            },
            ..card(RequestKind::Movie, 771)
        }
    }
    fn cards(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![self.card()]) })
    }
}
impl DiscoverSource for Speaks {
    fn language(&self) -> String {
        (*self.0.lock().unwrap()).to_owned()
    }
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        self.cards()
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        self.cards()
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        self.cards()
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        self.cards()
    }
    fn detail(&self, _: RequestKind, _: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async {
            Ok(TitleDetail {
                card: self.card(),
                tvdb_id: None,
                anime: false,
                facts: Default::default(),
                page: Default::default(),
                specials: None,
                seasons: vec![],
            })
        })
    }
}

#[tokio::test]
async fn a_new_language_of_the_server_shows_at_once_in_the_search() {
    let store = Store::new();
    let speaks = Speaks::default();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store),
        sink: Arc::new(Sink::default()),
        clock: Arc::new(|| 1_000_000_000_i64),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(Fake::default()),
        discover: Some(Arc::new(speaks.clone())),
    });
    let u = user(2);
    let titles = || async {
        let found = svc.search(&u, "home alone", 1).await.unwrap();
        let open = svc.detail(&u, RequestKind::Movie, 771).await.unwrap();
        (found[0].card.title.clone(), open.detail.card.title)
    };
    let german = "Kevin – Allein zu Haus".to_owned();
    assert_eq!(titles().await, (german.clone(), german));
    *speaks.0.lock().unwrap() = "en";
    let english = "Home Alone".to_owned();
    assert_eq!(titles().await, (english.clone(), english));
}

/// Names every title once; after that TMDB does not answer any more.
#[derive(Clone, Default)]
struct GoesAway(Arc<Mutex<u32>>);
impl DiscoverSource for GoesAway {
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move {
            *self.0.lock().unwrap() += 1;
            if *self.0.lock().unwrap() > 1 {
                return Err("offline".to_owned());
            }
            Tmdb.detail(kind, id).await
        })
    }
}

/// Without TMDB the page of a title shows what was known of it, and says nothing new about others.
#[tokio::test]
async fn a_title_seen_before_opens_while_tmdb_does_not_answer() {
    let (store, now) = (Store::new(), Arc::new(Mutex::new(1_000_000_000_i64)));
    let (clock, away) = (Arc::clone(&now), GoesAway::default());
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store),
        sink: Arc::new(Sink::default()),
        clock: Arc::new(move || *clock.lock().unwrap()),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(Fake::default()),
        discover: Some(Arc::new(away.clone())),
    });
    let u = user(2);
    svc.detail(&u, RequestKind::Movie, 771).await.unwrap();
    *now.lock().unwrap() += 600_000;
    let again = svc.detail(&u, RequestKind::Movie, 771).await.unwrap();
    assert_eq!(again.detail.card.title, "Title 771");
    assert_eq!(*away.0.lock().unwrap(), 2, "TMDB was asked first");
    let other = svc.detail(&u, RequestKind::Movie, 772).await.unwrap_err();
    assert!(matches!(other, EngineError::External { .. }), "{other:?}");
}

/// Somebody turns pages with a quick hand (four times the start page of the requests with its rows,
/// twenty titles) and is let through; and whoever used up even that can still ask for a title.
#[tokio::test]
async fn looking_around_never_refuses_a_request() {
    let r = rig();
    let u = user(2);
    for _ in 0..4 * 12 + 20 {
        r.svc.search(&u, "matrix", 1).await.unwrap();
    }
    while r.svc.search(&u, "matrix", 1).await.is_ok() {}
    let e = r.svc.detail(&u, RequestKind::Movie, 603).await.unwrap_err();
    assert!(matches!(e, EngineError::Busy { .. }));
    let asked = r
        .svc
        .request_title(&u, RequestKind::Movie, 603, None, NewRequest::default())
        .await;
    assert!(!matches!(asked, Err(EngineError::Busy { .. })), "{asked:?}");
    // Its own count holds: a script that presses all the time is stopped.
    let mut busy = 0;
    for _ in 0..engine_requests::ASKS_PER_MINUTE + 5 {
        let again = r
            .svc
            .request_title(&u, RequestKind::Movie, 603, None, NewRequest::default())
            .await;
        busy += u32::from(matches!(again, Err(EngineError::Busy { .. })));
    }
    assert_eq!(busy, 6);
}

/// The pictures of a page never use up the calls that open a title, and have a limit of their own.
#[tokio::test]
async fn posters_have_their_own_count() {
    use engine_requests::POSTERS_PER_MINUTE;
    let r = rig();
    let u = user(2);
    for _ in 0..POSTERS_PER_MINUTE {
        r.svc.poster(&u, "/abc.jpg").await.unwrap();
    }
    let e = r.svc.poster(&u, "/abc.jpg").await.unwrap_err();
    assert!(matches!(e, EngineError::Busy { .. }));
    r.svc.search(&u, "matrix", 1).await.unwrap();
    *r.now.lock().unwrap() += 61_000;
    r.svc.poster(&u, "/abc.jpg").await.unwrap();
}

// Everybody sees the requests of others by default, but only the owner changes
// or removes a pending one.
#[test]
fn a_normal_user_sees_others_requests_but_changes_only_their_own() {
    let r = rig();
    let (u, v) = (user(2), user(3));
    let mine = r.svc.create(&u, movie_req(1)).unwrap();
    let theirs = r.svc.create(&v, movie_req(2)).unwrap();
    let seen = r.svc.list(&u, RequestFilter::default()).unwrap();
    assert_eq!(seen.len(), 2, "the default rights include viewing requests");
    assert!(r.svc.get(&u, theirs.id).is_ok());
    // Not theirs: no approve, no decline, no edit, no delete.
    assert!(matches!(
        r.svc.approve(&u, theirs.id),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.update(&u, theirs.id, EditRequest::default()),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.delete(&u, theirs.id),
        Err(EngineError::Forbidden)
    ));
    // A user whose view right is taken away is back to their own.
    grant(&r, &user(4), |g| g.revoke(RequestPerm::REQUEST_VIEW));
    assert!(matches!(
        r.svc.get(&user(4), mine.id),
        Err(EngineError::NotFound)
    ));
    assert!(
        r.svc
            .list(&user(4), RequestFilter::default())
            .unwrap()
            .is_empty()
    );
    // The owner removes their own pending request.
    r.svc.delete(&u, mine.id).unwrap();
}

#[test]
fn only_a_pending_request_can_be_edited_and_choices_need_the_advanced_right() {
    let r = rig();
    let u = user(2);
    let q = r.svc.create(&u, tv_req(40, &[(1, 8)])).unwrap();
    let e = r
        .svc
        .update(
            &u,
            q.id,
            EditRequest {
                seasons: Some(vec![(1, 8), (2, 10)]),
                ..EditRequest::default()
            },
        )
        .unwrap();
    assert_eq!(e.seasons.len(), 2);
    assert!(matches!(
        r.svc.update(
            &u,
            q.id,
            EditRequest {
                root_folder: Some("/x".into()),
                ..EditRequest::default()
            }
        ),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.update(
            &u,
            q.id,
            EditRequest {
                seasons: Some(vec![]),
                ..EditRequest::default()
            }
        ),
        Err(EngineError::Invalid { .. })
    ));
    // A manager may choose the folder.
    let e = r
        .svc
        .update(
            &r.admin,
            q.id,
            EditRequest {
                root_folder: Some("/tv".into()),
                ..EditRequest::default()
            },
        )
        .unwrap();
    assert_eq!(e.root_folder.as_deref(), Some("/tv"));
    // Approved: not editable any more, not even by the owner.
    r.svc.approve(&r.admin, q.id).unwrap();
    assert!(matches!(
        r.svc.update(&u, q.id, EditRequest::default()),
        Err(EngineError::Invalid { field, .. }) if field == "state"
    ));
}

#[test]
fn the_31st_request_in_ten_minutes_is_rate_limited() {
    let r = rig();
    let m = user(5);
    grant(&r, &m, |g| {
        g.quota_movies = None;
        g.quota_series = None;
    });
    for i in 0..30 {
        r.svc.create(&m, movie_req(1000 + i)).unwrap();
    }
    let Err(EngineError::Busy { retry_after }) = r.svc.create(&m, movie_req(2000)) else {
        panic!("expected the rate limit");
    };
    assert!(retry_after.as_secs() >= 1 && retry_after.as_secs() <= 600);
    // Another user is not affected; the window passes.
    r.svc.create(&user(6), movie_req(2001)).unwrap();
    *r.now.lock().unwrap() += 601_000;
    r.svc.create(&m, movie_req(2000)).unwrap();
}

// R4: auto-approve per kind and 4K, the server default quota, managers ignore the quota.
#[test]
fn auto_approve_is_split_by_movie_show_and_4k() {
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| {
        g.grant(RequestPerm::AUTO_APPROVE_MOVIE | RequestPerm::REQUEST_4K_ALL);
    });
    let m = r.svc.create(&u, movie_req(1)).unwrap();
    assert_eq!(m.state, RequestState::Approved);
    let t = r.svc.create(&u, tv_req(2, &[(1, 3)])).unwrap();
    assert_eq!(
        t.state,
        RequestState::Pending,
        "shows are not auto-approved"
    );
    let mut n = movie_req(3);
    n.is_4k = true;
    assert_eq!(
        r.svc.create(&u, n).unwrap().state,
        RequestState::Pending,
        "4K needs its own auto-approve right"
    );
    grant(&r, &u, |g| {
        g.grant(RequestPerm::REQUEST_4K_ALL | RequestPerm::AUTO_APPROVE_4K_MOVIE);
    });
    let mut n = movie_req(4);
    n.is_4k = true;
    assert_eq!(r.svc.create(&u, n).unwrap().state, RequestState::Approved);
}

#[test]
fn the_server_default_quota_applies_until_a_user_has_an_own_one() {
    let r = rig();
    let (u, v) = (user(2), user(3));
    assert!(matches!(
        r.svc.set_quota_defaults(&u, QuotaDefaults::default()),
        Err(EngineError::Forbidden)
    ));
    r.svc
        .set_quota_defaults(
            &r.admin,
            QuotaDefaults {
                movies: Some(1),
                series: None,
                seasons: None,
                days: 7,
            },
        )
        .unwrap();
    r.svc.create(&u, movie_req(1)).unwrap();
    assert!(matches!(
        r.svc.create(&u, movie_req(2)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            ..
        })
    ));
    // Shows have no limit by the default.
    r.svc.create(&u, tv_req(3, &[(1, 2)])).unwrap();
    // An own quota wins over the default.
    grant(&r, &v, |g| g.quota_movies = Some(3));
    for t in 10..13 {
        r.svc.create(&v, movie_req(t)).unwrap();
    }
    // A manager ignores the quota.
    let m = user(4);
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    for t in 20..24 {
        r.svc.create(&m, movie_req(t)).unwrap();
    }
}

#[test]
fn a_duplicate_does_not_burn_the_rate_limit_and_delete_does_not_free_the_quota() {
    let r = rig();
    let m = user(5);
    grant(&r, &m, |g| {
        g.quota_movies = None;
    });
    for _ in 0..40 {
        r.svc.create(&m, movie_req(1)).unwrap();
    }
    for i in 0..29 {
        r.svc.create(&m, movie_req(10 + i)).unwrap();
    }
    // 30 slots used by 30 real requests; the 40 duplicates took none.
    assert!(matches!(
        r.svc.create(&m, movie_req(99)),
        Err(EngineError::Busy { .. })
    ));
    let u = user(6);
    grant(&r, &u, |g| g.quota_movies = Some(1));
    let first = r.svc.create(&u, movie_req(200)).unwrap();
    r.svc.delete(&u, first.id).unwrap();
    assert!(matches!(
        r.svc.create(&u, movie_req(201)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            ..
        })
    ));
}

#[test]
fn edited_seasons_are_checked_and_viewers_do_not_see_server_choices() {
    let r = rig();
    let (u, v) = (user(2), user(3));
    let q = r.svc.create(&u, tv_req(40, &[(1, 8)])).unwrap();
    let other = r.svc.create(&v, tv_req(40, &[(2, 8)])).unwrap();
    assert_ne!(q.id, other.id);
    let bad = |s: u32| EditRequest {
        seasons: Some(vec![(s, 1)]),
        ..EditRequest::default()
    };
    assert!(matches!(
        r.svc.update(&u, q.id, bad(4_000_000_000)),
        Err(EngineError::Invalid { .. })
    ));
    assert!(matches!(
        r.svc.update(&u, q.id, bad(2)),
        Err(EngineError::Invalid { .. })
    ));
    assert!(r.svc.update(&u, q.id, bad(3)).is_ok());
    // A manager's folder choice is not shown to another normal user.
    r.svc
        .update(
            &r.admin,
            q.id,
            EditRequest {
                root_folder: Some("/tv".into()),
                ..EditRequest::default()
            },
        )
        .unwrap();
    assert_eq!(
        r.svc.get(&u, q.id).unwrap().root_folder.as_deref(),
        Some("/tv")
    );
    assert_eq!(r.svc.get(&v, q.id).unwrap().root_folder, None);
}

#[test]
fn old_flag_rights_keep_the_finer_bits_the_user_has() {
    let r = rig();
    let u = user(8);
    grant(&r, &u, |g| g.revoke(RequestPerm::REQUEST_VIEW));
    let flags: RequestRights =
        serde_json::from_value(serde_json::json!({"request": true, "manage": false})).unwrap();
    // Flags only: the view bit the user does not have is not added, others they have stay.
    r.svc.set_rights(&r.admin, Some(u.id), &flags).unwrap();
    assert!(
        !r.svc
            .rights(&u)
            .unwrap()
            .perm
            .contains(RequestPerm::REQUEST_VIEW)
    );
    let w = user(9);
    grant(&r, &w, |g| g.grant(RequestPerm::VIEW_BLOCKLIST));
    r.svc.set_rights(&r.admin, Some(w.id), &flags).unwrap();
    let p = r.svc.rights(&w).unwrap().perm;
    assert!(p.contains(RequestPerm::VIEW_BLOCKLIST) && p.contains(RequestPerm::REQUEST_VIEW));
}

fn sonarr_with(r: &Rig, extras: ArrExtras) {
    r.svc
        .arr_create(
            &r.admin,
            ArrInput {
                kind: ArrKind::Sonarr,
                name: "Sonarr".into(),
                url: "http://192.168.1.5:8989".into(),
                api_key: Some("radarr-secret-key-1234".into()),
                profile_id: Some(4),
                root_folder: Some("/media".into()),
                is_4k: false,
                is_default: false,
                tags: vec![1],
                series_type: None,
                minimum_availability: None,
                extras,
            },
        )
        .unwrap();
}

#[tokio::test]
async fn an_anime_series_uses_the_anime_profile_folder_tags_and_language_of_the_server() {
    let r = rig();
    sonarr_with(
        &r,
        ArrExtras {
            language_profile_id: Some(2),
            anime_profile_id: Some(7),
            anime_root_folder: Some("/anime".into()),
            anime_language_profile_id: Some(3),
            anime_tags: vec![5],
            anime_series_type: None,
            monitor_new_seasons: false,
            season_folder: false,
            tag_requests: false,
        },
    );
    let go = |tmdb: i64| {
        r.svc.request_title(
            &r.admin,
            RequestKind::Tv,
            tmdb,
            Some(vec![1]),
            NewRequest::default(),
        )
    };
    let normal = go(95_396).await.unwrap();
    sent(&r, &normal).await;
    let anime = go(900_001).await.unwrap();
    sent(&r, &anime).await;
    assert_eq!(normal.series_type, None);
    assert_eq!(anime.series_type.as_deref(), Some("anime"));
    let sent = r.fake.series.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    let (n, a) = (&sent[0], &sent[1]);
    assert_eq!(
        (
            n.profile_id,
            n.root_folder.as_str(),
            n.tags.clone(),
            n.language_profile_id
        ),
        (4, "/media", vec![1], Some(2))
    );
    assert_eq!(
        (
            a.profile_id,
            a.root_folder.as_str(),
            a.tags.clone(),
            a.language_profile_id
        ),
        (7, "/anime", vec![1, 5], Some(3))
    );
    assert_eq!(a.series_type, "anime");
    assert!(!a.monitor_new_seasons && !a.season_folder);
}

// Seerr's `animeSeriesType`: for absolute numbers or not, as the Sonarr behind it wants it.
#[tokio::test]
async fn an_anime_is_sent_with_the_series_type_the_server_wants_for_anime() {
    let r = rig();
    let extras = serde_json::json!({"animeProfileId": 7, "animeRootFolder": "/anime", "animeSeriesType": "standard"});
    sonarr_with(&r, serde_json::from_value(extras).unwrap());
    let (kind, n) = (RequestKind::Tv, NewRequest::default());
    let q = r
        .svc
        .request_title(&r.admin, kind, 900_001, Some(vec![1]), n)
        .await
        .unwrap();
    sent(&r, &q).await;
    // It is still an anime: its profile and folder.
    assert_eq!(q.series_type.as_deref(), Some("anime"));
    let sent = r.fake.series.lock().unwrap().clone();
    assert_eq!((sent[0].profile_id, &*sent[0].root_folder), (7, "/anime"));
    assert_eq!(sent[0].series_type, "standard");
}

#[tokio::test]
async fn the_extras_are_stored_and_shown_and_default_to_watching_new_seasons() {
    let r = rig();
    sonarr(&r);
    let v = r.svc.arr_list(&r.admin).unwrap();
    assert_eq!(v[0].extras, ArrExtras::default());
    assert!(v[0].extras.monitor_new_seasons && v[0].extras.season_folder);
    let mut input = ArrInput {
        kind: ArrKind::Sonarr,
        name: "Sonarr".into(),
        url: "http://192.168.1.5:8989".into(),
        api_key: None,
        profile_id: None,
        root_folder: None,
        is_4k: false,
        is_default: true,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: ArrExtras {
            anime_tags: vec![5, 6],
            anime_root_folder: Some("/anime".into()),
            ..ArrExtras::default()
        },
    };
    let id = v[0].id.parse().unwrap();
    let after = r.svc.arr_update(&r.admin, id, input.clone()).unwrap();
    assert_eq!(after.extras.anime_tags, vec![5, 6]);
    assert_eq!(
        r.svc.arr_list(&r.admin).unwrap()[0]
            .extras
            .anime_root_folder
            .as_deref(),
        Some("/anime")
    );
    input.extras.anime_tags = (0..40).collect();
    assert!(r.svc.arr_update(&r.admin, id, input).is_err());
}

// ---- Swiftly Wish admin: switch, approve with overrides, season quota, blocklist ----

fn server_id(r: &Rig, kind: ArrKind) -> Id {
    let v = r.svc.arr_list(&r.admin).unwrap();
    v.iter()
        .find(|s| s.kind == kind)
        .unwrap()
        .id
        .parse()
        .unwrap()
}

#[test]
fn the_global_switch_approves_per_kind_and_only_admins_touch_it() {
    use engine_domain::requests::AutoApprove;
    let r = rig();
    let u = user(2);
    assert_eq!(r.svc.auto_approve().unwrap(), AutoApprove::default());
    assert_eq!(
        r.svc.create(&u, movie_req(1)).unwrap().state,
        RequestState::Pending
    );
    assert!(matches!(
        r.svc.set_auto_approve(&u, AutoApprove::default()),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.auto_approve_view(&u),
        Err(EngineError::Forbidden)
    ));
    r.svc
        .set_auto_approve(
            &r.admin,
            AutoApprove {
                movie: true,
                ..AutoApprove::default()
            },
        )
        .unwrap();
    let m = r.svc.create(&u, movie_req(2)).unwrap();
    assert_eq!(m.state, RequestState::Approved);
    assert_eq!(m.approved_by, Some(u.id));
    // Shows and 4K stay manual.
    assert_eq!(
        r.svc.create(&u, tv_req(3, &[(1, 2)])).unwrap().state,
        RequestState::Pending
    );
    let mut four = movie_req(4);
    four.is_4k = true;
    grant(&r, &u, |g| g.grant(RequestPerm::REQUEST_4K_ALL));
    assert_eq!(r.svc.create(&u, four).unwrap().state, RequestState::Pending);
}

/// One switch for everybody: it holds for people who join later (an invited account has no rights
/// of its own either) and for rows saved by hand; switched off, a right given by hand stays.
#[test]
fn the_switch_holds_for_people_who_join_later_and_leaves_own_rights_alone() {
    use engine_domain::requests::AutoApprove;
    let r = rig();
    let (own, plain, later) = (user(2), user(3), user(4));
    grant(&r, &own, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    grant(&r, &plain, |_| {});
    let films = |movie| AutoApprove {
        movie,
        ..AutoApprove::default()
    };
    r.svc.set_auto_approve(&r.admin, films(true)).unwrap();
    // Joins after the switch was set; nobody touched the account's rights.
    ensure_user(&r, &later);
    let state = |a: &Actor, tmdb| r.svc.create(a, movie_req(tmdb)).unwrap().state;
    for (n, a) in [&own, &plain, &later].into_iter().enumerate() {
        assert_eq!(state(a, 10 + n as i64), RequestState::Approved);
    }
    r.svc.set_auto_approve(&r.admin, films(false)).unwrap();
    assert_eq!(state(&own, 20), RequestState::Approved, "given by hand");
    assert_eq!(state(&plain, 21), RequestState::Pending);
    assert_eq!(state(&later, 22), RequestState::Pending);
}

#[tokio::test]
async fn approve_with_overrides_checks_the_live_lists_and_sends_in_one_call() {
    use engine_requests::ApproveOverrides;
    let r = rig();
    radarr(&r);
    sonarr(&r);
    let (rad, son) = (
        server_id(&r, ArrKind::Radarr),
        server_id(&r, ArrKind::Sonarr),
    );
    let (u, m, v) = (user(2), user(3), user(4));
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    grant(&r, &v, |g| g.revoke(RequestPerm::REQUEST_VIEW));
    let a = r.svc.create(&u, movie_req(10)).unwrap();
    // Not a manager: forbidden; a user who may not see it: not found.
    let o = || ApproveOverrides {
        profile_id: Some(4),
        ..ApproveOverrides::default()
    };
    assert!(matches!(
        r.svc.approve_with(&u, a.id, o()).await,
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.approve_with(&v, a.id, o()).await,
        Err(EngineError::NotFound)
    ));
    // Every wrong choice is refused and nothing is saved.
    for bad in [
        ApproveOverrides {
            profile_id: Some(99),
            ..ApproveOverrides::default()
        },
        ApproveOverrides {
            root_folder: Some("/etc".into()),
            ..ApproveOverrides::default()
        },
        ApproveOverrides {
            tags: Some(vec![99]),
            ..ApproveOverrides::default()
        },
        ApproveOverrides {
            server: Some(son),
            ..ApproveOverrides::default()
        },
        ApproveOverrides {
            server: Some(id(77)),
            ..ApproveOverrides::default()
        },
        ApproveOverrides {
            language_profile_id: Some(1),
            ..ApproveOverrides::default()
        },
        ApproveOverrides {
            seasons: Some(vec![1]),
            ..ApproveOverrides::default()
        },
    ] {
        assert!(
            matches!(
                r.svc.approve_with(&m, a.id, bad).await,
                Err(EngineError::Invalid { .. })
            ),
            "a wrong choice must be refused"
        );
        assert_eq!(r.svc.get(&m, a.id).unwrap().state, RequestState::Pending);
    }
    let done = r
        .svc
        .approve_with(
            &m,
            a.id,
            ApproveOverrides {
                server: Some(rad),
                profile_id: Some(4),
                root_folder: Some("/media".into()),
                ..ApproveOverrides::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(done.state, RequestState::Approved);
    assert_eq!((done.profile_id, done.arr_service_id), (Some(4), Some(rad)));
    assert_eq!(done.approved_by, Some(m.id));
    let sent = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(sent.state, RequestState::Processing);
    assert_eq!(
        r.fake.added.lock().unwrap().as_slice(),
        ["movie 10 profile 4 folder /media"]
    );
    // A second approval is a state error, not a second send.
    assert!(matches!(
        r.svc.approve_with(&m, a.id, o()).await,
        Err(EngineError::Invalid { .. })
    ));
    // A show: other seasons and a language profile.
    let t = r.svc.create(&u, tv_req(11, &[(1, 2)])).unwrap();
    let done = r
        .svc
        .approve_with(
            &m,
            t.id,
            ApproveOverrides {
                seasons: Some(vec![2]),
                language_profile_id: Some(1),
                ..ApproveOverrides::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(done.state, RequestState::Approved);
    assert_eq!(done.language_profile_id, Some(1));
    assert_eq!(
        done.seasons.iter().map(|s| s.season).collect::<Vec<_>>(),
        [2]
    );
    // Without overrides it is the plain approve.
    let p = r.svc.create(&u, movie_req(12)).unwrap();
    assert_eq!(
        r.svc
            .approve_with(&m, p.id, ApproveOverrides::default())
            .await
            .unwrap()
            .state,
        RequestState::Approved
    );
}

#[tokio::test]
async fn arr_options_are_for_managers_and_carry_no_address_or_key() {
    let r = rig();
    radarr(&r);
    let (u, m) = (user(2), user(3));
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    assert!(matches!(
        r.svc.arr_options(&u).await,
        Err(EngineError::Forbidden)
    ));
    let o = r.svc.arr_options(&m).await.unwrap();
    assert_eq!(o.len(), 1);
    assert!(o[0].reachable);
    assert_eq!(o[0].profiles.len(), 1);
    assert_eq!(o[0].root_folders[0].path, "/media");
    let text = serde_json::to_string(&o).unwrap();
    assert!(!text.contains("192.168") && !text.contains("secret"));
}

fn arr_input(kind: ArrKind, profile: Option<i64>, root: Option<&str>) -> ArrInput {
    ArrInput {
        kind,
        name: "Arr".into(),
        url: "http://192.168.1.5:7878".into(),
        api_key: Some("radarr-secret-key-1234".into()),
        profile_id: profile,
        root_folder: root.map(str::to_owned),
        is_4k: false,
        is_default: true,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: Default::default(),
    }
}

/// The window names what a request without a choice gets, and the same goes out.
#[tokio::test]
async fn standard_names_the_profile_and_folder_that_go_out() {
    let r = rig();
    r.fake
        .sonarr
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut input = arr_input(ArrKind::Sonarr, None, None);
    input.extras.anime_profile_id = Some(7);
    input.extras.anime_root_folder = Some("/anime".into());
    let svc = r.svc.arr_create(&r.admin, input.clone()).unwrap();
    let standard = |tmdb: i64| {
        let (svc, admin) = (r.svc.clone(), r.admin);
        async move {
            let l = svc.arr_options_for(&admin, RequestKind::Tv, tmdb).await;
            let o = l.unwrap().remove(0);
            (o.standard_profile_id, o.standard_root_folder)
        }
    };
    let id: Id = svc.id.parse().unwrap();
    // Nothing saved: the first one Sonarr lists. Anime (ids from 900000 on in this fake) has its own.
    assert_eq!(standard(5).await, (Some(4), Some("/media".into())));
    assert_eq!(standard(900_001).await, (Some(7), Some("/anime".into())));
    // What is saved at the connection.
    input.profile_id = Some(7);
    input.root_folder = Some("/anime".into());
    r.svc.arr_update(&r.admin, id, input.clone()).unwrap();
    assert_eq!(standard(5).await, (Some(7), Some("/anime".into())));
    ensure_user(&r, &r.admin);
    let q = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Tv,
            5,
            Some(vec![1]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    sent(&r, &q).await;
    let went = r.fake.series.lock().unwrap().last().cloned().unwrap();
    assert_eq!((went.profile_id, went.root_folder.as_str()), (7, "/anime"));
    // A rule comes before both.
    let rule: engine_requests::OverrideRule =
        serde_json::from_value(serde_json::json!({"name": "Shows", "kind": "tv", "profileId": 4}))
            .unwrap();
    r.svc.set_overrides(&r.admin, vec![rule]).unwrap();
    assert_eq!(standard(5).await, (Some(4), Some("/anime".into())));
    // A profile that is gone has no name to show.
    r.svc.set_overrides(&r.admin, vec![]).unwrap();
    input.profile_id = Some(99);
    r.svc.arr_update(&r.admin, id, input).unwrap();
    assert_eq!(standard(5).await, (None, Some("/anime".into())));
}

/// "Standard" while approving and editing is what this very request takes along: the rule that was
/// written into it, the anime choice, and on another connection what is saved there.
#[tokio::test]
async fn standard_of_a_request_is_what_goes_out_when_it_is_approved() {
    let r = rig();
    r.fake
        .sonarr
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut input = arr_input(ArrKind::Sonarr, Some(4), Some("/media"));
    input.extras.anime_profile_id = Some(7);
    input.extras.anime_root_folder = Some("/anime".into());
    r.svc.arr_create(&r.admin, input).unwrap();
    let mut other = arr_input(ArrKind::Sonarr, Some(7), Some("/media"));
    other.is_default = false;
    other.name = "Other".into();
    r.svc.arr_create(&r.admin, other).unwrap();
    let mut uhd = arr_input(ArrKind::Sonarr, Some(4), None);
    uhd.is_4k = true;
    uhd.name = "4K".into();
    r.svc.arr_create(&r.admin, uhd).unwrap();
    // (name, goes here, profile, folder), the default first.
    let standard = |id: Id| {
        let (svc, admin) = (r.svc.clone(), r.admin);
        async move {
            let mut l = svc.arr_options_of(&admin, id).await.unwrap();
            l.sort_by_key(|o| (!o.is_default, o.is_4k));
            l.into_iter()
                .map(|o| {
                    let (p, f) = (o.standard_profile_id, o.standard_root_folder);
                    (o.name, o.target, p, f)
                })
                .collect::<Vec<_>>()
        }
    };
    let at = |n: &str, here: bool, p: i64, f: &str| (n.to_owned(), here, Some(p), Some(f.into()));
    let u = user(2);
    ensure_user(&r, &u);
    let plain = r.svc.create(&u, tv_req(5, &[(1, 2)])).unwrap();
    let l = standard(plain.id).await;
    assert_eq!(l[0], at("Arr", true, 4, "/media"));
    assert!(l.contains(&at("Other", false, 7, "/media")), "{l:?}");
    assert!(l.contains(&("4K".into(), false, None, None)), "{l:?}");
    // Anime is marked at the request.
    let mut n = tv_req(6, &[(1, 2)]);
    n.anime = true;
    let anime = r.svc.create(&u, n).unwrap();
    assert_eq!(standard(anime.id).await[0], at("Arr", true, 7, "/anime"));
    r.svc.approve(&r.admin, anime.id).unwrap();
    sent(&r, &anime).await;
    let went = r.fake.series.lock().unwrap().last().cloned().unwrap();
    assert_eq!((went.profile_id, went.root_folder.as_str()), (7, "/anime"));
    // A rule was written into the request when it was made; without it now it still counts.
    let rule: engine_requests::OverrideRule = serde_json::from_value(
        serde_json::json!({"name": "Shows", "kind": "tv", "profileId": 7, "users": [u.id.to_string()]}),
    )
    .unwrap();
    r.svc.set_overrides(&r.admin, vec![rule]).unwrap();
    let ruled = r.svc.create(&u, tv_req(7, &[(1, 2)])).unwrap();
    r.svc.set_overrides(&r.admin, vec![]).unwrap();
    assert_eq!(standard(ruled.id).await[0], at("Arr", true, 7, "/media"));
    assert_eq!(standard(plain.id).await[0], at("Arr", true, 4, "/media"));
    // Nobody's request promises nothing, and a plain person asks in vain.
    let none = standard(user(99).id).await;
    assert!(
        none.iter()
            .all(|(_, here, p, f)| !here && p.is_none() && f.is_none())
    );
    assert!(matches!(
        r.svc.arr_options_of(&u, plain.id).await,
        Err(EngineError::Forbidden)
    ));
}

/// Without a title nothing is promised, and only the connection a request goes to speaks.
#[tokio::test]
async fn standard_stands_only_on_the_connection_the_title_goes_to() {
    let r = rig();
    let mut other = arr_input(ArrKind::Radarr, Some(4), None);
    other.is_default = false;
    other.name = "Other".into();
    r.svc.arr_create(&r.admin, other).unwrap();
    r.svc
        .arr_create(&r.admin, arr_input(ArrKind::Radarr, Some(4), None))
        .unwrap();
    let plain = r.svc.arr_options(&r.admin).await.unwrap();
    assert!(plain.iter().all(|o| o.standard_profile_id.is_none()));
    let l = r
        .svc
        .arr_options_for(&r.admin, RequestKind::Movie, 603)
        .await
        .unwrap();
    for o in &l {
        let want = (o.name == "Arr").then_some(4);
        assert_eq!(o.standard_profile_id, want, "{}", o.name);
    }
    let l = r
        .svc
        .arr_options_for(&r.admin, RequestKind::Tv, 5)
        .await
        .unwrap();
    assert!(l.iter().all(|o| o.standard_profile_id.is_none()));
    assert!(matches!(
        r.svc
            .arr_options_for(&user(2), RequestKind::Movie, 603)
            .await,
        Err(EngineError::Forbidden)
    ));
}

#[test]
fn a_decline_reason_is_kept_up_to_300_characters() {
    let r = rig();
    let (u, m) = (user(2), user(3));
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    let a = r.svc.create(&u, movie_req(1)).unwrap();
    let d = r.svc.decline(&m, a.id, Some("  nope  ".into())).unwrap();
    assert_eq!(d.error.as_deref(), Some("nope"));
    let b = r.svc.create(&u, movie_req(2)).unwrap();
    let d = r.svc.decline(&m, b.id, Some("x".repeat(400))).unwrap();
    assert_eq!(d.error.unwrap().chars().count(), 300);
}

#[test]
fn seasons_are_counted_per_season_and_the_default_applies() {
    let r = rig();
    let (u, m) = (user(2), user(3));
    grant(&r, &u, |g| {
        g.quota_series = None;
        g.quota_seasons = Some(3);
    });
    r.svc.create(&u, tv_req(10, &[(1, 2), (2, 2)])).unwrap();
    // 2 used, a request for 2 more costs 2: over.
    let e = r.svc.create(&u, tv_req(11, &[(1, 2), (2, 2)])).unwrap_err();
    assert!(
        matches!(&e, EngineError::Refused { code: "request_quota_exceeded", message, retry_after: Some(_) } if message.contains("Staffeln")),
        "{e:?}"
    );
    let one = r.svc.create(&u, tv_req(11, &[(1, 2)])).unwrap();
    assert!(r.svc.create(&u, tv_req(12, &[(1, 2)])).is_err());
    // Deleting the request does not free the seasons.
    r.svc.delete(&u, one.id).unwrap();
    assert!(r.svc.create(&u, tv_req(12, &[(1, 2)])).is_err());
    // Movies are not season-limited; managers are exempt.
    r.svc.create(&u, movie_req(1)).unwrap();
    grant(&r, &m, |g| {
        g.grant(RequestPerm::MANAGE_REQUESTS);
        g.quota_seasons = Some(1);
    });
    r.svc.create(&m, tv_req(20, &[(1, 2), (2, 2)])).unwrap();
    // The window passes.
    *r.now.lock().unwrap() += 8 * 86_400_000;
    r.svc.create(&u, tv_req(12, &[(1, 2)])).unwrap();
    // The server default reaches a user without an own quota.
    let w = user(5);
    r.svc
        .set_quota_defaults(
            &r.admin,
            QuotaDefaults {
                seasons: Some(1),
                ..QuotaDefaults::default()
            },
        )
        .unwrap();
    assert!(matches!(
        r.svc.create(&w, tv_req(30, &[(1, 2), (2, 2)])),
        Err(EngineError::Refused { .. })
    ));
    r.svc.create(&w, tv_req(30, &[(1, 2)])).unwrap();
}

#[test]
fn the_seerr_quota_view_counts_the_tv_limit_in_seasons() {
    // Seerr's TV quota is a season count (what the Seerr move writes into `quota_seasons`); the
    // Seerr-compatible quota route must show that limit and what is used of it, not "no limit".
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| {
        g.quota_series = None;
        g.quota_seasons = Some(4);
        g.quota_days = 14;
    });
    r.svc
        .create(&u, tv_req(10, &[(1, 2), (2, 2), (3, 2)]))
        .unwrap();
    let q = r.svc.quota(&u, u.id).unwrap();
    assert_eq!((q.tv_limit, q.tv_used, q.days), (Some(4), 3, 14));
    // A person limited by shows (not seasons) keeps the show count.
    let v = user(3);
    grant(&r, &v, |g| {
        g.quota_series = Some(2);
        g.quota_seasons = None;
    });
    r.svc.create(&v, tv_req(11, &[(1, 2), (2, 2)])).unwrap();
    let q = r.svc.quota(&v, v.id).unwrap();
    assert_eq!((q.tv_limit, q.tv_used), (Some(2), 1));
}

#[test]
fn a_blocked_title_is_refused_with_its_own_key() {
    let r = rig();
    let (u, m) = (user(2), user(3));
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    let new = |tmdb, tvdb| engine_requests::NewBlock {
        kind: RequestKind::Movie,
        tmdb_id: tmdb,
        tvdb_id: tvdb,
        title: "Bad Movie".into(),
        reason: Some("no".into()),
    };
    assert!(matches!(
        r.svc.block_add(&u, new(Some(5), None)),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(r.svc.blocklist(&m), Err(EngineError::Forbidden)));
    assert!(matches!(
        r.svc.block_add(&r.admin, new(None, None)),
        Err(EngineError::Invalid { .. })
    ));
    let e = r.svc.block_add(&r.admin, new(Some(5), None)).unwrap();
    // The same title twice is one entry.
    assert_eq!(
        r.svc.block_add(&r.admin, new(Some(5), None)).unwrap().id,
        e.id
    );
    assert_eq!(r.svc.blocklist(&r.admin).unwrap().len(), 1);
    for who in [&u, &m, &r.admin] {
        assert!(
            matches!(
                r.svc.create(who, movie_req(5)),
                Err(EngineError::Refused {
                    code: "request_blocked",
                    retry_after: None,
                    ..
                })
            ),
            "everybody is refused"
        );
    }
    r.svc.create(&u, movie_req(6)).unwrap();
    // A show is matched by its TVDB id too (tv_req carries 371980).
    r.svc
        .block_add(
            &r.admin,
            engine_requests::NewBlock {
                kind: RequestKind::Tv,
                tmdb_id: None,
                tvdb_id: Some(371_980),
                title: "Severance".into(),
                reason: None,
            },
        )
        .unwrap();
    assert!(matches!(
        r.svc.create(&u, tv_req(77, &[(1, 2)])),
        Err(EngineError::Refused {
            code: "request_blocked",
            ..
        })
    ));
    // Remove: asked again works; an unknown id is not found.
    assert!(matches!(
        r.svc.block_remove(&u, e.id),
        Err(EngineError::Forbidden)
    ));
    r.svc.block_remove(&r.admin, e.id).unwrap();
    assert!(matches!(
        r.svc.block_remove(&r.admin, e.id),
        Err(EngineError::NotFound)
    ));
    r.svc.create(&u, movie_req(5)).unwrap();
}

#[test]
fn a_declined_request_can_be_blocked_but_a_pending_one_not() {
    let r = rig();
    let (u, m) = (user(2), user(3));
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    let a = r.svc.create(&u, movie_req(8)).unwrap();
    assert!(matches!(
        r.svc.block_from_request(&r.admin, a.id, None),
        Err(EngineError::Invalid { .. })
    ));
    r.svc.decline(&m, a.id, Some("not here".into())).unwrap();
    assert!(matches!(
        r.svc.block_from_request(&m, a.id, None),
        Err(EngineError::Forbidden)
    ));
    let e = r
        .svc
        .block_from_request(&r.admin, a.id, Some("never".into()))
        .unwrap();
    assert_eq!((e.tmdb_id, e.title.as_str()), (Some(8), "Title 8"));
    assert!(matches!(
        r.svc.create(&u, movie_req(8)),
        Err(EngineError::Refused {
            code: "request_blocked",
            ..
        })
    ));
}

// ---- watchlist auto-request and partial requests (Seerr parity) ----

/// A user who may request and whose watchlist makes requests (movies, shows or both).
fn auto_user(r: &Rig, n: u8, bits: RequestPerm) -> Actor {
    let u = user(n);
    grant(r, &u, |g| g.grant(bits));
    u
}

fn seasons_of(q: &engine_domain::requests::Request) -> Vec<u32> {
    q.seasons.iter().map(|s| s.season).collect()
}

fn requested(a: AutoOutcome) -> engine_domain::requests::Request {
    match a {
        AutoOutcome::Requested(q) => *q,
        other => panic!("expected a request, got {other:?}"),
    }
}

#[tokio::test]
async fn a_watchlist_title_becomes_one_request_for_a_user_with_the_right() {
    let r = rig();
    let u = auto_user(&r, 2, RequestPerm::AUTO_REQUEST);
    let a = r
        .svc
        .watchlist_add(&u, RequestKind::Movie, 603)
        .await
        .unwrap();
    assert!(a.added);
    let q = requested(a.auto);
    assert_eq!(
        (q.user_id, q.tmdb_id, q.state),
        (u.id, Some(603), RequestState::Pending)
    );
    // The request is linked to the watchlist, so its notice can say so.
    assert!(r.svc.made_by_watchlist(q.id));
    // Adding it again changes nothing: still one request, one row.
    let again = r
        .svc
        .watchlist_add(&u, RequestKind::Movie, 603)
        .await
        .unwrap();
    assert!(!again.added);
    assert!(matches!(again.auto, AutoOutcome::Off));
    let all = r.svc.list(&r.admin, RequestFilter::default()).unwrap();
    assert_eq!(all.len(), 1);
    let list = r.svc.watchlist(&u).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].title, "Title 603");
    assert_eq!(
        list[0].request.as_ref().unwrap().state,
        RequestState::Pending
    );
    // Somebody else's list is empty.
    let other = user(3);
    ensure_user(&r, &other);
    assert!(r.svc.watchlist(&other).unwrap().is_empty());
    // The event went out, so the notice exists.
    assert!(
        r.sink
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::RequestChanged { request } if *request == q.id))
    );
}

#[tokio::test]
async fn a_show_from_the_watchlist_asks_for_every_season_but_the_specials() {
    let r = rig();
    let u = auto_user(&r, 2, RequestPerm::AUTO_REQUEST_TV);
    let q = requested(
        r.svc
            .watchlist_add(&u, RequestKind::Tv, 700_001)
            .await
            .unwrap()
            .auto,
    );
    assert_eq!(seasons_of(&q), vec![1, 2]);
}

#[tokio::test]
async fn without_the_right_or_for_the_other_kind_the_title_only_lands_on_the_list() {
    let r = rig();
    let plain = user(2);
    ensure_user(&r, &plain);
    let a = r
        .svc
        .watchlist_add(&plain, RequestKind::Movie, 603)
        .await
        .unwrap();
    assert!(a.added && matches!(a.auto, AutoOutcome::Off));
    assert!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .is_empty()
    );
    // The movie bit does not cover shows.
    let m = auto_user(&r, 3, RequestPerm::AUTO_REQUEST_MOVIE);
    assert!(matches!(
        r.svc
            .watchlist_add(&m, RequestKind::Tv, 95_396)
            .await
            .unwrap()
            .auto,
        AutoOutcome::Off
    ));
    assert!(matches!(
        r.svc
            .watchlist_add(&m, RequestKind::Movie, 604)
            .await
            .unwrap()
            .auto,
        AutoOutcome::Requested(_)
    ));
    // The bit alone is not enough: a user who may not request at all gets no request.
    let nothing = user(4);
    grant(&r, &nothing, |g| {
        g.perm = RequestPerm::AUTO_REQUEST;
    });
    assert!(matches!(
        r.svc
            .watchlist_add(&nothing, RequestKind::Movie, 605)
            .await
            .unwrap()
            .auto,
        AutoOutcome::Off
    ));
}

#[tokio::test]
async fn the_user_can_switch_the_auto_request_off_and_on() {
    let r = rig();
    let u = auto_user(&r, 2, RequestPerm::AUTO_REQUEST);
    let v = r.svc.auto_request_view(&u).unwrap();
    assert!(v.available && v.enabled);
    let v = r.svc.set_auto_request(&u, false).unwrap();
    assert!(v.available && !v.enabled);
    assert!(matches!(
        r.svc
            .watchlist_add(&u, RequestKind::Movie, 603)
            .await
            .unwrap()
            .auto,
        AutoOutcome::Off
    ));
    assert!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .is_empty()
    );
    // On again: the title that is on the list already gets its request now.
    r.svc.set_auto_request(&u, true).unwrap();
    let a = r
        .svc
        .watchlist_add(&u, RequestKind::Movie, 603)
        .await
        .unwrap();
    assert!(!a.added);
    assert!(matches!(a.auto, AutoOutcome::Requested(_)));
    // Without the right there is nothing to switch.
    let plain = user(3);
    ensure_user(&r, &plain);
    let v = r.svc.auto_request_view(&plain).unwrap();
    assert!(!v.available);
    assert!(matches!(
        r.svc.set_auto_request(&plain, false),
        Err(EngineError::Forbidden)
    ));
}

#[tokio::test]
async fn the_normal_rules_hold_for_a_watchlist_request() {
    let r = rig();
    // Blocklist: refused, but the title stays on the list.
    let u = auto_user(&r, 2, RequestPerm::AUTO_REQUEST);
    r.svc
        .block_add(
            &r.admin,
            engine_requests::NewBlock {
                kind: RequestKind::Movie,
                tmdb_id: Some(5),
                tvdb_id: None,
                title: "Bad".into(),
                reason: None,
            },
        )
        .unwrap();
    let a = r
        .svc
        .watchlist_add(&u, RequestKind::Movie, 5)
        .await
        .unwrap();
    assert!(matches!(a.auto, AutoOutcome::Blocked));
    assert_eq!(r.svc.watchlist(&u).unwrap().len(), 1);
    // Quota: one movie per window, the second title waits on the list.
    let l = auto_user(&r, 3, RequestPerm::AUTO_REQUEST);
    grant(&r, &l, |g| {
        g.grant(RequestPerm::AUTO_REQUEST);
        g.quota_inherit = false;
        g.quota_movies = Some(1);
    });
    assert!(matches!(
        r.svc
            .watchlist_add(&l, RequestKind::Movie, 10)
            .await
            .unwrap()
            .auto,
        AutoOutcome::Requested(_)
    ));
    let a = r
        .svc
        .watchlist_add(&l, RequestKind::Movie, 11)
        .await
        .unwrap();
    assert!(a.added);
    assert!(matches!(a.auto, AutoOutcome::Limit(ref m) if !m.is_empty()));
    assert_eq!(r.svc.watchlist(&l).unwrap().len(), 2);
    // Auto-approve: the request starts approved (and goes to Radarr when one is connected).
    radarr(&r);
    let p = auto_user(
        &r,
        4,
        RequestPerm::AUTO_REQUEST | RequestPerm::AUTO_APPROVE_MOVIE,
    );
    let q = requested(
        r.svc
            .watchlist_add(&p, RequestKind::Movie, 20)
            .await
            .unwrap()
            .auto,
    );
    // Approved at once; the title goes to Radarr behind the answer.
    assert_eq!(q.state, RequestState::Approved);
    assert_eq!(q.approved_by, Some(p.id));
    assert_eq!(sent(&r, &q).await.state, RequestState::Processing);
    // A title somebody asked for already: no second request.
    let o = auto_user(&r, 5, RequestPerm::AUTO_REQUEST);
    let q2 = requested(
        r.svc
            .watchlist_add(&o, RequestKind::Movie, 20)
            .await
            .unwrap()
            .auto,
    );
    assert_eq!(q2.id, q.id);
    assert!(!r.svc.made_by_watchlist(Id::from_bytes([9; 16])));
}

#[tokio::test]
async fn a_title_in_the_library_does_not_go_on_the_outside_list_and_removing_works() {
    let r = rig();
    let u = auto_user(&r, 2, RequestPerm::AUTO_REQUEST);
    lib_item(&r, "movie", "dune", None, true, &[("tmdb", "603")]);
    assert!(matches!(
        r.svc.watchlist_add(&u, RequestKind::Movie, 603).await,
        Err(EngineError::Invalid { .. })
    ));
    assert!(r.svc.watchlist(&u).unwrap().is_empty());
    r.svc
        .watchlist_add(&u, RequestKind::Movie, 604)
        .await
        .unwrap();
    r.svc.watchlist_remove(&u, RequestKind::Movie, 604).unwrap();
    assert!(matches!(
        r.svc.watchlist_remove(&u, RequestKind::Movie, 604),
        Err(EngineError::NotFound)
    ));
    // The request stays when the title leaves the list.
    assert_eq!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn only_an_admin_sets_the_request_options_and_they_default_to_open() {
    use engine_domain::requests::RequestOptions;
    let r = rig();
    let u = user(2);
    assert_eq!(r.svc.request_options().unwrap(), RequestOptions::default());
    assert!(r.svc.request_options().unwrap().partial_seasons);
    assert!(matches!(
        r.svc.set_request_options(&u, RequestOptions::default()),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.request_options_view(&u),
        Err(EngineError::Forbidden)
    ));
    let off = RequestOptions {
        partial_seasons: false,
        specials: false,
    };
    r.svc.set_request_options(&r.admin, off).unwrap();
    assert_eq!(r.svc.request_options_view(&r.admin).unwrap(), off);
}

#[tokio::test]
async fn single_seasons_follow_the_switch_and_whole_series_otherwise() {
    use engine_domain::requests::RequestOptions;
    let r = rig();
    let u = user(2);
    // On (default): the named seasons.
    let q = r
        .svc
        .request_title(
            &u,
            RequestKind::Tv,
            100,
            Some(vec![2]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![2]);
    // Off: whatever the caller names, the whole show is asked for.
    r.svc
        .set_request_options(
            &r.admin,
            RequestOptions {
                partial_seasons: false,
                specials: true,
            },
        )
        .unwrap();
    let q = r
        .svc
        .request_title(
            &u,
            RequestKind::Tv,
            101,
            Some(vec![2]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![1, 2]);
    // Nor can a pending request be cut down to some seasons.
    assert!(matches!(
        r.svc
            .edit(
                &u,
                q.id,
                engine_requests::EditRequestNumbers {
                    seasons: Some(vec![1]),
                    ..Default::default()
                }
            )
            .await,
        Err(EngineError::Invalid { .. })
    ));
}

// Whoever approves may not cut a show down to some seasons either; what was asked for before the switch still goes through.
#[tokio::test]
async fn with_whole_shows_only_nobody_approves_single_seasons() {
    use engine_domain::requests::RequestOptions;
    use engine_requests::ApproveOverrides;
    let r = rig();
    let u = user(2);
    let ask = async |id: i64| {
        let n = NewRequest::default();
        let want = Some(vec![1, 2]);
        r.svc
            .request_title(&u, RequestKind::Tv, id, want, n)
            .await
            .unwrap()
    };
    let cut = |s: Vec<u32>| ApproveOverrides {
        seasons: Some(s),
        ..ApproveOverrides::default()
    };
    let (free, held) = (ask(100).await, ask(101).await);
    // On: a manager may choose.
    let q = r.svc.approve_with(&r.admin, free.id, cut(vec![2])).await;
    assert_eq!(seasons_of(&q.unwrap()), vec![2]);
    let off = RequestOptions {
        partial_seasons: false,
        specials: true,
    };
    r.svc.set_request_options(&r.admin, off).unwrap();
    let q = r.svc.approve_with(&r.admin, held.id, cut(vec![2])).await;
    assert!(matches!(q, Err(EngineError::Invalid { .. })), "{q:?}");
    let now = r.svc.get(&r.admin, held.id).unwrap();
    assert_eq!(
        (now.state, seasons_of(&now)),
        (RequestState::Pending, vec![1, 2])
    );
    let q = r.svc.approve_with(&r.admin, held.id, cut(vec![2, 1])).await;
    assert_eq!(seasons_of(&q.unwrap()).len(), 2);
}

#[tokio::test]
async fn specials_beside_the_seasons_can_be_asked_for_by_name() {
    let r = rig();
    let ask = |a: Actor, id: i64, s: Option<Vec<u32>>| {
        let svc = r.svc.clone();
        async move {
            svc.request_title(&a, RequestKind::Tv, id, s, NewRequest::default())
                .await
        }
    };
    let q = ask(user(2), 600_001, Some(vec![0])).await.unwrap();
    assert_eq!(seasons_of(&q), vec![0]);
    assert_eq!(q.seasons[0].episodes, 3);
    let q = ask(user(2), 600_002, Some(vec![0, 2])).await.unwrap();
    assert_eq!(seasons_of(&q), vec![0, 2]);
    // The whole show is its numbered seasons.
    let q = ask(user(2), 600_003, None).await.unwrap();
    assert_eq!(seasons_of(&q), vec![1, 2]);
    // They can be added to a request that waits.
    let q = r
        .svc
        .edit(
            &user(2),
            q.id,
            engine_requests::EditRequestNumbers {
                seasons: Some(vec![0, 1]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![0, 1]);
    // A show without specials has none to give.
    assert!(matches!(
        ask(user(2), 5, Some(vec![0])).await,
        Err(EngineError::Invalid { .. })
    ));
}

#[tokio::test]
async fn specials_are_asked_for_only_while_the_switch_allows() {
    use engine_domain::requests::RequestOptions;
    let r = rig();
    let u = user(2);
    // On: season 0 can be named, and "all" includes it.
    let q = r
        .svc
        .request_title(
            &u,
            RequestKind::Tv,
            700_001,
            Some(vec![0, 1]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![0, 1]);
    let q = r
        .svc
        .request_title(&u, RequestKind::Tv, 700_002, None, NewRequest::default())
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![0, 1, 2]);
    let set = |partial, specials| {
        r.svc
            .set_request_options(
                &r.admin,
                RequestOptions {
                    partial_seasons: partial,
                    specials,
                },
            )
            .unwrap();
    };
    // Off: naming season 0 is refused, "all" leaves it out, and create refuses it too.
    set(true, false);
    assert!(matches!(
        r.svc
            .request_title(
                &u,
                RequestKind::Tv,
                700_003,
                Some(vec![0]),
                NewRequest::default()
            )
            .await,
        Err(EngineError::Invalid { .. })
    ));
    let q = r
        .svc
        .request_title(&u, RequestKind::Tv, 700_004, None, NewRequest::default())
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![1, 2]);
    assert!(matches!(
        r.svc.create(&u, tv_req(700_005, &[(0, 3), (1, 2)])),
        Err(EngineError::Invalid { .. })
    ));
    // Whole series and no specials: seasons 1 and 2, whatever is named.
    set(false, false);
    let q = r
        .svc
        .request_title(
            &u,
            RequestKind::Tv,
            700_006,
            Some(vec![1]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![1, 2]);
    // Whole series with specials: all three.
    set(false, true);
    let q = r
        .svc
        .request_title(
            &u,
            RequestKind::Tv,
            700_007,
            Some(vec![1]),
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(seasons_of(&q), vec![0, 1, 2]);
}

// ---- delete with files and the cleanup rule ----

const DAY: i64 = 86_400_000;

/// A user has played a library item to the end at `at` (and maybe keeps it as a favourite).
fn played(r: &Rig, u: &Actor, key: &str, at: i64, favourite: bool) {
    ensure_user(r, u);
    let (uid, key) = (u.id, key.to_owned());
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR REPLACE INTO user_item_data(user_id,content_key,played,play_count,position_ms,is_favorite,last_played_at,updated_at,rev) VALUES (?1,?2,1,1,0,?3,?4,?4,0)",
                    rusqlite::params![uid.as_bytes().to_vec(), key, i64::from(favourite), at],
                )
                .unwrap();
            let event = Id::from_bytes(rand::random()).as_bytes().to_vec();
            tx.conn()
                .execute(
                    "INSERT INTO play_event(id,user_id,item_id,kind,position_ms,method,client,device_name,at) SELECT ?1,?2,id,'stop',1000,'direct','','',?4 FROM item WHERE content_key = ?3",
                    rusqlite::params![event, uid.as_bytes().to_vec(), key, at],
                )
                .unwrap();
            tx.conn()
                .execute(
                    "INSERT INTO play_event_detail(event_id,watched_ms,completed,title) VALUES (?1,1000,1,'')",
                    [event],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
}

/// A favourite without a play (somebody who did not request the title keeps it).
fn favourite(r: &Rig, u: &Actor, key: &str) {
    ensure_user(r, u);
    let (uid, key) = (u.id, key.to_owned());
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR REPLACE INTO user_item_data(user_id,content_key,played,play_count,position_ms,is_favorite,updated_at,rev) VALUES (?1,?2,0,0,0,1,0,0)",
                    rusqlite::params![uid.as_bytes().to_vec(), key],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
}

/// Asks on day 1: whoever watches a title later has asked for it before.
fn asked_on_day_1(r: &Rig, who: &Actor, n: NewRequest) -> engine_domain::requests::Request {
    let now = std::mem::replace(&mut *r.now.lock().unwrap(), DAY);
    let q = r.svc.create(who, n).unwrap();
    *r.now.lock().unwrap() = now;
    q
}

/// A movie that was requested, sent to Radarr (id 42) and then showed up in the library.
async fn available_movie(r: &Rig, who: &Actor, tmdb: i64) -> engine_domain::requests::Request {
    grant(r, who, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    let q = asked_on_day_1(r, who, movie_req(tmdb));
    r.svc.dispatch(q.id).await.unwrap();
    add_movie(r, tmdb);
    r.svc.evaluate_open().unwrap();
    let q = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(q.state, RequestState::Available);
    q
}

/// A show with one episode in each of seasons 1 and 2, requested by Maria (season 1) and Tom
/// (season 2), sent to Sonarr (id 9) and complete in the library.
async fn available_show(r: &Rig, maria: &Actor, tom: &Actor) -> (Id, Id) {
    sonarr(r);
    for u in [maria, tom] {
        grant(r, u, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    }
    let a = asked_on_day_1(r, maria, tv_req(95_396, &[(1, 1)]));
    let b = asked_on_day_1(r, tom, tv_req(95_396, &[(2, 1)]));
    assert_ne!(a.id, b.id);
    r.svc.dispatch(a.id).await.unwrap();
    r.svc.dispatch(b.id).await.unwrap();
    let series = lib_item(
        r,
        "series",
        "sev",
        None,
        false,
        &[("tmdb", "95396"), ("tvdb", "371980")],
    );
    for n in [1, 2] {
        let s = lib_item(r, "season", &format!("sev-s{n}"), Some(series), false, &[]);
        r.store
            .db()
            .write_blocking(move |tx| {
                tx.conn()
                    .execute(
                        "INSERT INTO season(item_id, number) VALUES (?1, ?2)",
                        rusqlite::params![s.as_bytes().to_vec(), n],
                    )
                    .unwrap();
                Ok(())
            })
            .unwrap();
        add_episode(r, series, s, &format!("s{n}e1"), n);
    }
    r.svc.evaluate_open().unwrap();
    for q in [&a, &b] {
        assert_eq!(
            r.svc.get(&r.admin, q.id).unwrap().state,
            RequestState::Available
        );
    }
    (a.id, b.id)
}

fn rules_on(r: &Rig, movie: bool, tv: bool, days: u32) {
    use engine_domain::requests::{CleanupRule, CleanupRules};
    r.svc
        .set_cleanup_rules(
            &r.admin,
            CleanupRules {
                movie: CleanupRule {
                    enabled: movie,
                    days,
                },
                tv: CleanupRule { enabled: tv, days },
            },
        )
        .unwrap();
}

fn live_movie(r: &Rig, tmdb: i64) -> bool {
    use engine_domain::requests::AvailabilityRepo;
    r.store.movie_in_library(tmdb).unwrap()
}

// REQ-DEL-1
#[tokio::test]
async fn an_admin_deletes_a_request_with_its_files_and_the_plain_delete_keeps_them() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    let q = available_movie(&r, &maria, 603).await;
    // Only an admin may delete files.
    assert!(matches!(
        r.svc.delete_with_files(&maria, q.id, None).await,
        Err(EngineError::Forbidden)
    ));
    assert!(r.fake.deleted.lock().unwrap().is_empty());
    // The plain delete leaves the files alone.
    let other = available_movie(&r, &maria, 604).await;
    r.svc.delete(&r.admin, other.id).unwrap();
    assert!(r.fake.deleted.lock().unwrap().is_empty());
    assert!(live_movie(&r, 604));
    // With files: Radarr deletes, the request and the library item go.
    assert!(
        r.svc
            .delete_with_files(&r.admin, q.id, None)
            .await
            .unwrap()
            .request
    );
    assert_eq!(*r.fake.deleted.lock().unwrap(), ["m603"]);
    assert!(matches!(
        r.svc.get(&r.admin, q.id),
        Err(EngineError::NotFound)
    ));
    assert!(!live_movie(&r, 603));
    // Seasons of a movie make no sense.
    let again = available_movie(&r, &maria, 605).await;
    assert!(matches!(
        r.svc
            .delete_with_files(&r.admin, again.id, Some(vec![1]))
            .await,
        Err(EngineError::Invalid { .. })
    ));
}

// REQ-DEL-2
#[tokio::test]
async fn a_show_drops_single_seasons_and_keeps_the_other_request() {
    let r = rig();
    let (maria, tom) = (user(2), user(3));
    let (a, b) = available_show(&r, &maria, &tom).await;
    // A season the request does not hold is refused.
    assert!(matches!(
        r.svc.delete_with_files(&r.admin, a, Some(vec![2])).await,
        Err(EngineError::Invalid { .. })
    ));
    // Maria's request holds only season 1, so the whole request goes, but Tom still holds season
    // 2: only the file of season 1 is deleted.
    assert!(
        r.svc
            .delete_with_files(&r.admin, a, None)
            .await
            .unwrap()
            .request
    );
    assert_eq!(*r.fake.deleted.lock().unwrap(), ["s1e1"]);
    assert!(matches!(r.svc.get(&r.admin, a), Err(EngineError::NotFound)));
    let left = {
        use engine_domain::requests::AvailabilityRepo;
        r.store
            .series_seasons(Some(95_396), None)
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|h| h.season)
            .collect::<Vec<_>>()
    };
    assert_eq!(left, vec![2]);
    // Tom's request is the last one: now his file goes, too.
    assert!(
        r.svc
            .delete_with_files(&r.admin, b, None)
            .await
            .unwrap()
            .request
    );
    assert_eq!(*r.fake.deleted.lock().unwrap(), ["s1e1", "s2e1"]);
}

// REQ-DEL-3
#[tokio::test]
async fn one_season_of_a_request_goes_and_the_request_keeps_the_rest() {
    let r = rig();
    sonarr(&r);
    let maria = user(2);
    grant(&r, &maria, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    let q = r
        .svc
        .create(&maria, tv_req(95_396, &[(1, 1), (2, 1)]))
        .unwrap();
    r.svc.dispatch(q.id).await.unwrap();
    let series = lib_item(
        &r,
        "series",
        "sev",
        None,
        false,
        &[("tmdb", "95396"), ("tvdb", "371980")],
    );
    for n in [1, 2] {
        let s = lib_item(&r, "season", &format!("sev-s{n}"), Some(series), false, &[]);
        add_episode(&r, series, s, &format!("s{n}e1"), n);
    }
    r.svc.evaluate_open().unwrap();
    assert!(
        !r.svc
            .delete_with_files(&r.admin, q.id, Some(vec![1]))
            .await
            .unwrap()
            .request
    );
    assert_eq!(*r.fake.deleted.lock().unwrap(), ["s1e1"]);
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(
        got.seasons.iter().map(|s| s.season).collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(got.state, RequestState::Available);
}

// The Radarr a request was meant for is gone: it goes to the one there is now, but nothing is deleted there with a foreign id.
#[tokio::test]
async fn a_request_of_a_removed_connection_goes_to_the_new_one() {
    let r = rig();
    radarr(&r);
    let old = r.svc.arr_list(&r.admin).unwrap()[0].id.clone();
    let q = processing_movie_at(&r, 603).await;
    let sent_before = r.svc.create(&user(2), movie_req(604)).unwrap();
    let choice = engine_requests::ApproveOverrides {
        server: Some(old.parse().unwrap()),
        profile_id: Some(4),
        root_folder: Some("/media".into()),
        ..Default::default()
    };
    let waiting = r
        .svc
        .approve_with(&r.admin, sent_before.id, choice)
        .await
        .unwrap();
    assert_eq!(
        (waiting.profile_id, waiting.root_folder.as_deref()),
        (Some(4), Some("/media"))
    );
    r.svc.arr_delete(&r.admin, old.parse().unwrap()).unwrap();
    radarr(&r);
    let there = sent(&r, &waiting).await;
    assert_eq!(there.state, RequestState::Processing);
    // The profile and the folder of the old one mean nothing in the new one.
    assert_eq!((there.profile_id, there.root_folder), (None, None));
    assert!(matches!(
        r.svc.delete_with_files(&r.admin, q.id, None).await,
        Err(EngineError::Invalid { .. })
    ));
    assert!(r.fake.deleted.lock().unwrap().is_empty());
}

// Ten at once against a limit of two: two get through.
#[test]
fn the_limit_holds_for_requests_made_at_the_same_moment() {
    let r = rig();
    let u = user(2);
    grant(&r, &u, |g| {
        g.quota_movies = Some(2);
        g.quota_days = 7;
    });
    let start = std::sync::Barrier::new(10);
    let made = std::thread::scope(|s| {
        let all: Vec<_> = (1..=10)
            .map(|tmdb| {
                let (svc, start) = (&r.svc, &start);
                s.spawn(move || {
                    start.wait();
                    svc.create(&u, movie_req(tmdb)).is_ok()
                })
            })
            .collect();
        all.into_iter()
            .map(|t| t.join().unwrap())
            .filter(|ok| *ok)
            .count()
    });
    assert_eq!(made, 2);
}

// Season 1 was there long before anybody asked for season 2 here: deleting the request leaves it alone.
#[tokio::test]
async fn deleting_with_files_keeps_the_seasons_nobody_requested_here() {
    let r = rig();
    sonarr(&r);
    let maria = user(2);
    grant(&r, &maria, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    let series = lib_item(
        &r,
        "series",
        "sev",
        None,
        false,
        &[("tmdb", "95396"), ("tvdb", "371980")],
    );
    let old = lib_item(&r, "season", "sev-s1", Some(series), false, &[]);
    add_episode(&r, series, old, "s1e1", 1);
    let q = r.svc.create(&maria, tv_req(95_396, &[(2, 1)])).unwrap();
    r.svc.dispatch(q.id).await.unwrap();
    let new = lib_item(&r, "season", "sev-s2", Some(series), false, &[]);
    add_episode(&r, series, new, "s2e1", 2);
    r.svc.evaluate_open().unwrap();
    assert!(
        r.svc
            .delete_with_files(&r.admin, q.id, None)
            .await
            .unwrap()
            .request
    );
    assert_eq!(*r.fake.deleted.lock().unwrap(), ["s2e1"]);
    use engine_domain::requests::AvailabilityRepo;
    let left = r.store.series_seasons(Some(95_396), None).unwrap().unwrap();
    assert_eq!(left.iter().map(|h| h.season).collect::<Vec<_>>(), vec![1]);
}

// REQ-CLEAN-1
#[tokio::test]
async fn the_cleanup_is_off_by_default_and_for_admins_only() {
    use engine_domain::requests::{CleanupRule, CleanupRules};
    let r = rig();
    radarr(&r);
    assert_eq!(r.svc.cleanup_rules().unwrap(), CleanupRules::default());
    assert!(!r.svc.cleanup_rules().unwrap().movie.enabled);
    let maria = user(2);
    let on = CleanupRules {
        movie: CleanupRule {
            enabled: true,
            days: 5,
        },
        ..CleanupRules::default()
    };
    assert!(matches!(
        r.svc.set_cleanup_rules(&maria, on),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.cleanup_rules_view(&maria),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.cleanup_due(&maria),
        Err(EngineError::Forbidden)
    ));
    let bad = CleanupRules {
        movie: CleanupRule {
            enabled: true,
            days: 0,
        },
        ..CleanupRules::default()
    };
    assert!(matches!(
        r.svc.set_cleanup_rules(&r.admin, bad),
        Err(EngineError::Invalid { .. })
    ));
    // Watched long ago, but the rule is off: nothing happens.
    *r.now.lock().unwrap() = 400 * DAY;
    available_movie(&r, &maria, 603).await;
    played(&r, &maria, "m603", DAY, false);
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
    assert!(r.svc.cleanup_tick().await.unwrap().is_none());
    assert!(r.fake.deleted.lock().unwrap().is_empty());
    assert!(live_movie(&r, 603));
}

/// The last run was noted while the clock ran ahead: the daily round goes on a day later, and deletes
/// nothing before its time.
#[tokio::test]
async fn the_cleanup_goes_on_after_a_clock_that_ran_ahead() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    let at = |day: i64| *r.now.lock().unwrap() = day * DAY;
    rules_on(&r, true, false, 7);
    at(400 + 3650);
    assert!(r.svc.cleanup_tick().await.unwrap().is_some());
    at(400);
    available_movie(&r, &maria, 603).await;
    played(&r, &maria, "m603", 397 * DAY, false);
    assert!(r.svc.cleanup_tick().await.unwrap().is_none());
    at(401);
    let run = r.svc.cleanup_tick().await.unwrap();
    assert_eq!(run.map(|x| x.deleted), Some(0));
    assert!(live_movie(&r, 603));
    at(405);
    let run = r.svc.cleanup_tick().await.unwrap();
    assert_eq!(run.map(|x| x.deleted), Some(1));
}

// REQ-CLEAN-2
#[tokio::test]
async fn a_watched_movie_is_deleted_after_its_days_and_only_for_the_kind_that_is_on() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    *r.now.lock().unwrap() = 400 * DAY;
    let q = available_movie(&r, &maria, 603).await;
    // Not watched: not on the list.
    rules_on(&r, true, false, 7);
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    // Watched 3 days ago: on the list, but its time is not up.
    played(&r, &maria, "m603", 397 * DAY, false);
    let due = r.svc.cleanup_due(&r.admin).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].request_ids, vec![q.id.to_string()]);
    assert_eq!(due[0].finished_at, 397 * DAY);
    assert_eq!(due[0].delete_at, 404 * DAY);
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
    assert!(live_movie(&r, 603));
    // Watched 8 days ago: the run deletes it.
    played(&r, &maria, "m603", 392 * DAY, false);
    let run = r.svc.run_cleanup().await.unwrap();
    assert_eq!((run.deleted, run.failed), (1, 0));
    assert_eq!(*r.fake.deleted.lock().unwrap(), ["m603"]);
    assert!(!live_movie(&r, 603));
    assert!(matches!(
        r.svc.get(&r.admin, q.id),
        Err(EngineError::NotFound)
    ));
    // The rule of the other kind is off: a movie rule never touches a show.
    let (tom, anna) = (user(3), user(4));
    let (a, _) = available_show(&r, &tom, &anna).await;
    for (u, k) in [(&tom, "s1e1"), (&anna, "s2e1")] {
        played(&r, u, k, 300 * DAY, false);
    }
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
    assert!(r.svc.get(&r.admin, a).is_ok());
}

// REQ-CLEAN-3
#[tokio::test]
async fn a_show_waits_until_every_requester_has_watched_it() {
    let r = rig();
    let (maria, tom) = (user(2), user(3));
    *r.now.lock().unwrap() = 400 * DAY;
    let (a, b) = available_show(&r, &maria, &tom).await;
    rules_on(&r, false, true, 10);
    // Maria saw her season, Tom did not: the show stays.
    played(&r, &maria, "s1e1", 300 * DAY, false);
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    // Tom saw only the season he did not ask for: still nothing.
    played(&r, &tom, "s1e1", 350 * DAY, false);
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    // Tom finishes his season: the time counts from the last one who finished.
    played(&r, &tom, "s2e1", 380 * DAY, false);
    let due = r.svc.cleanup_due(&r.admin).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].finished_at, 380 * DAY);
    assert_eq!(due[0].delete_at, 390 * DAY);
    let mut ids = due[0].request_ids.clone();
    ids.sort();
    let mut want = vec![a.to_string(), b.to_string()];
    want.sort();
    assert_eq!(ids, want);
    let run = r.svc.run_cleanup().await.unwrap();
    assert_eq!((run.deleted, run.failed), (1, 0));
    let del = r.fake.deleted.lock().unwrap().clone();
    assert_eq!(del, ["s1e1", "s2e1"]);
    assert!(matches!(r.svc.get(&r.admin, a), Err(EngineError::NotFound)));
    assert!(matches!(r.svc.get(&r.admin, b), Err(EngineError::NotFound)));
}

// REQ-CLEAN-4
#[tokio::test]
async fn a_favourite_of_anybody_protects_the_title() {
    let r = rig();
    radarr(&r);
    let (maria, tom) = (user(2), user(3));
    *r.now.lock().unwrap() = 400 * DAY;
    available_movie(&r, &maria, 603).await;
    rules_on(&r, true, true, 1);
    played(&r, &maria, "m603", 100 * DAY, false);
    assert_eq!(r.svc.cleanup_due(&r.admin).unwrap().len(), 1);
    // Tom never asked for it, but keeps it as a favourite.
    favourite(&r, &tom, "m603");
    assert!(r.svc.cleanup_due(&r.admin).unwrap().is_empty());
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 0);
    assert!(live_movie(&r, 603));
    // The requester's own favourite protects it as well.
    let anna = user(4);
    available_movie(&r, &anna, 700).await;
    played(&r, &anna, "m700", 100 * DAY, true);
    assert!(
        r.svc
            .cleanup_due(&r.admin)
            .unwrap()
            .iter()
            .all(|d| d.tmdb_id != 700)
    );
    // And a favourite episode protects its show.
    let (bob, eve) = (user(5), user(6));
    available_show(&r, &bob, &eve).await;
    played(&r, &bob, "s1e1", 100 * DAY, false);
    played(&r, &eve, "s2e1", 100 * DAY, false);
    assert!(
        r.svc
            .cleanup_due(&r.admin)
            .unwrap()
            .iter()
            .any(|d| d.kind == RequestKind::Tv)
    );
    favourite(&r, &tom, "s2e1");
    assert!(
        r.svc
            .cleanup_due(&r.admin)
            .unwrap()
            .iter()
            .all(|d| d.kind != RequestKind::Tv)
    );
}

// REQ-CLEAN-5
#[tokio::test]
async fn the_dry_list_writes_nothing_and_only_requested_titles_count() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    *r.now.lock().unwrap() = 400 * DAY;
    rules_on(&r, true, true, 1);
    available_movie(&r, &maria, 603).await;
    played(&r, &maria, "m603", 100 * DAY, false);
    // In the library and watched, but nobody asked for it here.
    add_movie(&r, 900);
    played(&r, &maria, "m900", 100 * DAY, false);
    // Asked for, but it was in the library already (no service behind it): never ours to delete.
    add_movie(&r, 901);
    let own = r.svc.create(&maria, movie_req(901)).unwrap();
    assert_eq!(own.state, RequestState::Available);
    played(&r, &maria, "m901", 100 * DAY, false);

    let before = r
        .svc
        .list(&r.admin, RequestFilter::default())
        .unwrap()
        .len();
    let last = r.svc.cleanup_rules_view(&r.admin).unwrap();
    for _ in 0..3 {
        let due = r.svc.cleanup_due(&r.admin).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].tmdb_id, 603);
    }
    assert_eq!(
        r.svc
            .list(&r.admin, RequestFilter::default())
            .unwrap()
            .len(),
        before
    );
    assert_eq!(r.svc.cleanup_rules_view(&r.admin).unwrap(), last);
    assert!(r.fake.deleted.lock().unwrap().is_empty());
    assert!(live_movie(&r, 603) && live_movie(&r, 900) && live_movie(&r, 901));
    // The run takes the one title, the other two stay.
    assert_eq!(r.svc.run_cleanup().await.unwrap().deleted, 1);
    assert!(!live_movie(&r, 603) && live_movie(&r, 900) && live_movie(&r, 901));
    assert!(r.svc.get(&r.admin, own.id).is_ok());
}

// REQ-CLEAN-6
#[tokio::test]
async fn the_job_runs_once_a_day_and_a_failing_service_leaves_the_title() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    *r.now.lock().unwrap() = 400 * DAY;
    rules_on(&r, true, false, 1);
    let q = available_movie(&r, &maria, 603).await;
    played(&r, &maria, "m603", 100 * DAY, false);
    // Radarr is down: counted as failed, the request and the item stay.
    *r.fake.mode.lock().unwrap() = "net";
    let run = r.svc.cleanup_tick().await.unwrap().unwrap();
    assert_eq!((run.deleted, run.failed), (0, 1));
    assert!(r.svc.get(&r.admin, q.id).is_ok());
    assert!(live_movie(&r, 603));
    // Not again within the day, even though it failed.
    assert!(r.svc.cleanup_tick().await.unwrap().is_none());
    // The next day it tries again and works.
    *r.fake.mode.lock().unwrap() = "ok";
    *r.now.lock().unwrap() += 21 * 3_600_000;
    let run = r.svc.cleanup_tick().await.unwrap().unwrap();
    assert_eq!((run.deleted, run.failed), (1, 0));
    assert!(!live_movie(&r, 603));
}

#[test]
fn override_rules_fill_the_choices_of_a_plain_user_and_only_admins_edit_them() {
    use engine_domain::requests::TitleFacts;
    use engine_requests::OverrideRule;
    let r = rig();
    let u = user(2);
    let mut anime = OverrideRule {
        id: String::new(),
        name: "Anime".into(),
        enabled: true,
        kind: None,
        is_4k: None,
        users: vec![],
        genres: vec![16],
        languages: vec!["ja".into()],
        keywords: vec![],
        profile_id: Some(7),
        root_folder: Some("/anime".into()),
        tags: vec![5],
    };
    assert!(matches!(
        r.svc.set_overrides(&u, vec![anime.clone()]),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.overrides_view(&u),
        Err(EngineError::Forbidden)
    ));
    anime.name = " Anime ".into();
    let saved = r.svc.set_overrides(&r.admin, vec![anime]).unwrap();
    assert!(!saved[0].id.is_empty());
    assert_eq!(saved[0].name, "Anime");
    assert_eq!(r.svc.overrides_view(&r.admin).unwrap(), saved);

    // The user has no right to choose a profile, the rule still sets it.
    let mut n = movie_req(11);
    n.facts = TitleFacts {
        genres: vec![16, 35],
        language: Some("ja".into()),
        keywords: vec![],
        ..TitleFacts::default()
    };
    let hit = r.svc.create(&u, n).unwrap();
    assert_eq!(
        (hit.profile_id, hit.root_folder.as_deref(), hit.tags.clone()),
        (Some(7), Some("/anime"), vec![5])
    );
    let mut n = movie_req(12);
    n.facts = TitleFacts {
        genres: vec![16],
        language: Some("de".into()),
        keywords: vec![],
        ..TitleFacts::default()
    };
    let miss = r.svc.create(&u, n).unwrap();
    assert_eq!(
        (miss.profile_id, miss.root_folder, miss.tags),
        (None, None, vec![])
    );
}

#[tokio::test]
async fn discover_marks_a_watchlisted_title_for_that_person_only() {
    let r = rig();
    let u = auto_user(&r, 2, RequestPerm::AUTO_REQUEST);
    r.svc
        .watchlist_add(&u, RequestKind::Movie, 603)
        .await
        .unwrap();
    let mine = r.svc.search(&u, "matrix", 1).await.unwrap();
    assert!(mine.iter().any(|m| m.card.tmdb_id == 603 && m.on_watchlist));
    let other = r.svc.search(&user(3), "matrix", 1).await.unwrap();
    assert!(other.iter().all(|m| !m.on_watchlist));
    r.svc.watchlist_remove(&u, RequestKind::Movie, 603).unwrap();
    let gone = r.svc.search(&u, "matrix", 1).await.unwrap();
    assert!(gone.iter().all(|m| !m.on_watchlist));
}

// ---- WP-2: failed and stuck downloads ----

const DAY_MS: i64 = 86_400_000;
/// So long a failed download may still be followed by another one.
const GOES_ON_MS: i64 = 180_000;

fn changed_events(r: &Rig, id: Id) -> usize {
    r.sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, Event::RequestChanged { request } if *request == id))
        .count()
}

async fn processing_movie(r: &Rig) -> engine_domain::requests::Request {
    radarr(r);
    processing_movie_at(r, 603).await
}

async fn processing_movie_at(r: &Rig, tmdb: i64) -> engine_domain::requests::Request {
    let q = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Movie,
            tmdb,
            None,
            NewRequest::default(),
        )
        .await
        .unwrap();
    let q = sent(r, &q).await;
    assert_eq!(q.state, RequestState::Processing);
    q
}

fn queue_of(r: &Rig, tracked: Tracked, message: Option<&str>) {
    *r.fake.queue.lock().unwrap() = vec![QueueItem {
        arr_id: 42,
        tmdb_id: Some(603),
        progress: 30,
        tracked,
        message: message.map(str::to_owned),
        ..Default::default()
    }];
}

#[tokio::test]
async fn an_error_in_the_queue_fails_the_request_once_and_an_admin_can_retry() {
    let r = rig();
    let q = processing_movie(&r).await;
    queue_of(&r, Tracked::Error, Some("The download is missing files"));
    let before = changed_events(&r, q.id);
    r.svc.poll_queue().await.unwrap();
    // Radarr may take the next release by itself: for three minutes it is only a hint.
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing
    );
    *r.now.lock().unwrap() += GOES_ON_MS;
    r.svc.poll_queue().await.unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(got.state, RequestState::Failed);
    assert!(
        got.error
            .as_deref()
            .is_some_and(|e| e.contains("missing files")),
        "{:?}",
        got.error
    );
    // Three change events: the progress (30), the hint and the failure; none on the next poll.
    let after = changed_events(&r, q.id);
    assert_eq!(after - before, 3, "{before} -> {after}");
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        changed_events(&r, q.id),
        after,
        "the failure is announced once"
    );

    // The admin retries: sent again, processing again, and the old clock does not apply.
    r.svc.retry(&r.admin, q.id).unwrap();
    r.fake.queue.lock().unwrap().clear();
    r.svc.dispatch(q.id).await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing
    );
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing
    );
}

fn at_percent(r: &Rig, progress: u8) {
    *r.fake.queue.lock().unwrap() = vec![QueueItem {
        arr_id: 42,
        tmdb_id: Some(603),
        progress,
        ..Default::default()
    }];
}

// Seen on a real server: 9 percent on the page while SABnzbd was at 32. While somebody looks the percent is read alone and often.
#[tokio::test]
async fn the_percent_is_read_alone_while_a_download_runs_and_every_change_is_told() {
    let r = rig();
    let q = processing_movie(&r).await;
    assert!(!r.svc.loading(), "sent, but nothing loads yet");
    at_percent(&r, 9);
    r.svc.poll_queue().await.unwrap();
    assert!(r.svc.loading());
    let told = changed_events(&r, q.id);
    at_percent(&r, 32);
    assert!(!r.svc.poll_progress().await.unwrap());
    assert_eq!(r.svc.get(&r.admin, q.id).unwrap().progress, Some(32));
    assert_eq!(changed_events(&r, q.id), told + 1);
    r.svc.poll_progress().await.unwrap();
    assert_eq!(changed_events(&r, q.id), told + 1, "no change, no event");
    // Complete: nothing to look at often any more.
    at_percent(&r, 100);
    r.svc.poll_progress().await.unwrap();
    assert!(!r.svc.loading());
}

#[tokio::test]
async fn a_download_that_left_the_queue_is_handed_to_the_full_round() {
    let r = rig();
    let q = processing_movie(&r).await;
    at_percent(&r, 71);
    r.svc.poll_queue().await.unwrap();
    r.fake.queue.lock().unwrap().clear();
    assert!(r.svc.poll_progress().await.unwrap());
    assert_eq!(r.svc.get(&r.admin, q.id).unwrap().progress, Some(71));
    // Radarr has no file of it: it is searched again.
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.svc.get(&r.admin, q.id).unwrap().progress, None);
    assert!(!r.svc.loading());
}

// Between the import and the scan the page said "searching" again.
#[tokio::test]
async fn an_imported_film_stays_at_100_percent_until_the_library_has_it_or_ten_minutes_are_over() {
    let r = rig();
    let q = processing_movie(&r).await;
    at_percent(&r, 71);
    r.svc.poll_queue().await.unwrap();
    r.fake.queue.lock().unwrap().clear();
    *r.fake.seasons_there.lock().unwrap() = vec![0];
    for _ in 0..2 {
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.svc.get(&r.admin, q.id).unwrap().progress, Some(100));
    }
    *r.now.lock().unwrap() += 600_000;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.svc.get(&r.admin, q.id).unwrap().progress, None);
}

#[tokio::test]
async fn somebody_looks_while_a_socket_is_open_or_a_page_asks_again_and_again() {
    let r = rig();
    assert!(!r.svc.watched());
    let (one, two) = (r.svc.watch(), r.svc.watch());
    drop(one);
    assert!(r.svc.watched());
    drop(two);
    assert!(!r.svc.watched());
    r.svc.looked();
    *r.now.lock().unwrap() += 19_999;
    assert!(r.svc.watched());
    *r.now.lock().unwrap() += 1;
    assert!(!r.svc.watched());
}

fn failed_in_history(r: &Rig, history_id: i64, download_id: &str, message: Option<&str>) {
    r.fake
        .failed
        .lock()
        .unwrap()
        .push(engine_requests::arr::FailedDownload {
            history_id,
            arr_id: 42,
            season: None,
            download_id: Some(download_id.into()),
            message: message.map(str::to_owned),
        });
}

// WISH: Radarr drops a failed download from its queue by itself; the history makes it failed when no other release follows.
#[tokio::test]
async fn a_failure_in_the_history_that_nothing_follows_fails_the_request_and_an_admin_can_retry() {
    let r = rig();
    let q = processing_movie(&r).await;
    // First read of the service: only the mark is set (an older failure is not this request's).
    failed_in_history(&r, 10, "old", Some("An old failure"));
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing,
        "history from before the first read is ignored"
    );
    // The download fails: not in the queue any more, the history has the reason.
    failed_in_history(&r, 11, "nzo1", Some("Aborted, cannot be completed"));
    r.svc.poll_queue().await.unwrap();
    let before = changed_events(&r, q.id);
    *r.now.lock().unwrap() += GOES_ON_MS;
    r.svc.poll_queue().await.unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(got.state, RequestState::Failed);
    assert!(
        got.error
            .as_deref()
            .is_some_and(|e| e.contains("Aborted, cannot be completed")),
        "{:?}",
        got.error
    );
    let after = changed_events(&r, q.id);
    assert_eq!(after - before, 1, "one change event: the failure");
    r.svc.poll_queue().await.unwrap();
    assert_eq!(changed_events(&r, q.id), after, "announced once");
    // Retry works as for every failed request; the old row does not fail it again.
    r.svc.retry(&r.admin, q.id).unwrap();
    r.svc.dispatch(q.id).await.unwrap();
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing
    );
}

#[tokio::test]
async fn a_failure_in_the_history_waits_when_the_service_grabbed_another_release() {
    let r = rig();
    let q = processing_movie(&r).await;
    r.svc.poll_queue().await.unwrap();
    failed_in_history(&r, 11, "nzo1", Some("Aborted"));
    *r.fake.queue.lock().unwrap() = vec![QueueItem {
        arr_id: 42,
        tmdb_id: Some(603),
        progress: 5,
        download_id: Some("nzo2".into()),
        ..Default::default()
    }];
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing,
        "the service tries another release"
    );
}

// Seen with the real Radarr 7.1.2: "downloadFailed" is written, the queue is empty, and Radarr asks its indexers again (2 s with
// one of them, up to a minute with several). A look in between must not call the request failed.
#[tokio::test]
async fn a_failure_is_only_a_hint_while_the_service_looks_for_another_release() {
    let r = rig();
    let q = processing_movie(&r).await;
    r.svc.poll_queue().await.unwrap();
    let got = |r: &Rig| {
        let x = r.svc.get(&r.admin, q.id).unwrap();
        (x.state, x.error.is_some())
    };
    failed_in_history(&r, 11, "nzo1", Some("Aborted"));
    r.svc.poll_queue().await.unwrap();
    assert_eq!(got(&r), (RequestState::Processing, true));
    // It found one: the old failure is over, however long this one takes.
    *r.fake.queue.lock().unwrap() = vec![QueueItem {
        arr_id: 42,
        tmdb_id: Some(603),
        progress: 5,
        download_id: Some("nzo2".into()),
        ..Default::default()
    }];
    *r.now.lock().unwrap() += 60_000;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(got(&r), (RequestState::Processing, false));
    *r.now.lock().unwrap() += GOES_ON_MS;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(got(&r), (RequestState::Processing, false));
    // It fails, too, and so does the third one: the three minutes run from the last failure.
    r.fake.queue.lock().unwrap().clear();
    failed_in_history(&r, 12, "nzo2", Some("Aborted"));
    r.svc.poll_queue().await.unwrap();
    *r.now.lock().unwrap() += GOES_ON_MS - 1;
    failed_in_history(&r, 13, "nzo3", Some("Aborted"));
    r.svc.poll_queue().await.unwrap();
    *r.now.lock().unwrap() += GOES_ON_MS - 1;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(got(&r), (RequestState::Processing, true));
    *r.now.lock().unwrap() += 1;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(got(&r).0, RequestState::Failed);
}

// The next release was loaded and taken over between two looks: the queue never showed it.
#[tokio::test]
async fn a_failure_is_over_when_the_service_has_the_film_meanwhile() {
    let r = rig();
    let q = processing_movie(&r).await;
    r.svc.poll_queue().await.unwrap();
    failed_in_history(&r, 11, "nzo1", Some("Aborted"));
    r.svc.poll_queue().await.unwrap();
    *r.fake.has_file.lock().unwrap() = true;
    *r.now.lock().unwrap() += GOES_ON_MS;
    r.svc.poll_queue().await.unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!((got.state, got.error), (RequestState::Processing, None));
}

#[tokio::test]
async fn a_warning_keeps_the_request_processing_and_shows_a_hint_until_it_clears() {
    let r = rig();
    let q = processing_movie(&r).await;
    queue_of(&r, Tracked::Warning, Some("The download is stalled"));
    r.svc.poll_queue().await.unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(got.state, RequestState::Processing);
    assert!(got.error.as_deref().is_some_and(|e| e.contains("stalled")));
    // The same warning again changes nothing.
    let n = changed_events(&r, q.id);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(changed_events(&r, q.id), n);
    queue_of(&r, Tracked::Ok, None);
    r.svc.poll_queue().await.unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!((got.state, got.error), (RequestState::Processing, None));
}

#[tokio::test]
async fn a_download_out_of_sight_for_the_stuck_days_fails_and_a_file_in_the_service_saves_it() {
    let r = rig();
    let q = processing_movie(&r).await;
    assert_eq!(r.svc.stuck_days(), 7, "default");
    r.svc.poll_queue().await.unwrap();
    *r.now.lock().unwrap() += 6 * DAY_MS;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing,
        "6 days is not stuck"
    );
    // Seen in the queue again: the clock starts over.
    queue_of(&r, Tracked::Ok, None);
    r.svc.poll_queue().await.unwrap();
    r.fake.queue.lock().unwrap().clear();
    *r.now.lock().unwrap() += 6 * DAY_MS;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing
    );
    // 8 days out of sight, but the service holds a file: only the library is late.
    *r.now.lock().unwrap() += 2 * DAY_MS;
    *r.fake.has_file.lock().unwrap() = true;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Processing
    );
    // Nothing at all for 7 more days: failed, with the reason.
    *r.fake.has_file.lock().unwrap() = false;
    *r.now.lock().unwrap() += 7 * DAY_MS + 1;
    let n = changed_events(&r, q.id);
    r.svc.poll_queue().await.unwrap();
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(got.state, RequestState::Failed);
    assert_eq!(got.error.as_deref(), Some("Kein Download gefunden."));
    assert_eq!(
        changed_events(&r, q.id),
        n + 1,
        "one notice for the failure"
    );
}

#[tokio::test]
async fn the_stuck_days_are_an_admin_setting() {
    let r = rig();
    assert_eq!(r.svc.stuck_days_view(&r.admin).unwrap(), 7);
    r.svc.set_stuck_days(&r.admin, 2).unwrap();
    assert_eq!(r.svc.stuck_days(), 2);
    assert!(matches!(
        r.svc.set_stuck_days(&r.admin, 0),
        Err(EngineError::Invalid { .. })
    ));
    assert!(matches!(
        r.svc.set_stuck_days(&r.admin, 366),
        Err(EngineError::Invalid { .. })
    ));
    assert!(matches!(
        r.svc.set_stuck_days(&user(5), 3),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.stuck_days_view(&user(5)),
        Err(EngineError::Forbidden)
    ));
    let q = processing_movie(&r).await;
    r.svc.poll_queue().await.unwrap();
    *r.now.lock().unwrap() += 2 * DAY_MS + 1;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Failed,
        "the admin's two days apply"
    );
}

// ---- WP-3: the webhook closes a movie request at once ----

#[tokio::test]
async fn a_radarr_import_closes_the_open_movie_request_and_nothing_else() {
    let r = rig();
    let q = processing_movie(&r).await;
    let other = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Movie,
            604,
            None,
            NewRequest::default(),
        )
        .await
        .unwrap();
    sent(&r, &other).await;
    assert_eq!(r.svc.hook_movie_imported(603).unwrap(), 1);
    let got = r.svc.get(&r.admin, q.id).unwrap();
    assert_eq!(
        (got.state, got.progress, got.error),
        (RequestState::Available, None, None)
    );
    assert_eq!(
        r.svc.get(&r.admin, other.id).unwrap().state,
        RequestState::Processing,
        "another title is untouched"
    );
    // Idempotent, also with the scan loop afterwards.
    assert_eq!(r.svc.hook_movie_imported(603).unwrap(), 0);
    r.svc.evaluate_open().unwrap();
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Available
    );
    assert_eq!(r.svc.hook_movie_imported(604).unwrap(), 1);
}

// ---- WP-4: tag requests with the user name ----

fn name_user(r: &Rig, a: &Actor, name: &str) {
    ensure_user(r, a);
    let (uid, name) = (a.id, name.to_owned());
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "UPDATE user SET name = ?1 WHERE id = ?2",
                    rusqlite::params![name, uid.as_bytes().to_vec()],
                )
                .map(|_| ())
                .map_err(|e| EngineError::Io(e.to_string()))
        })
        .unwrap();
}

fn radarr_tagging(r: &Rig, on: bool) {
    r.svc
        .arr_create(
            &r.admin,
            ArrInput {
                kind: ArrKind::Radarr,
                name: "Radarr".into(),
                url: "http://192.168.1.5:7878".into(),
                api_key: Some("radarr-secret-key-1234".into()),
                profile_id: None,
                root_folder: None,
                is_4k: false,
                is_default: false,
                tags: vec![],
                series_type: None,
                minimum_availability: None,
                extras: ArrExtras {
                    tag_requests: on,
                    ..ArrExtras::default()
                },
            },
        )
        .unwrap();
}

#[tokio::test]
async fn the_switch_tags_requests_with_the_requesters_name_and_is_off_by_default() {
    assert!(!ArrExtras::default().tag_requests);
    let r = rig();
    name_user(&r, &r.admin, "Mara Winter");
    radarr_tagging(&r, true);
    let q = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Movie,
            603,
            None,
            NewRequest::default(),
        )
        .await
        .unwrap();
    sent(&r, &q).await;
    assert_eq!(
        r.fake.user_tags.lock().unwrap().as_slice(),
        [Some("mara-winter".to_owned())]
    );
    assert!(r.svc.arr_list(&r.admin).unwrap()[0].extras.tag_requests);

    let r = rig();
    name_user(&r, &r.admin, "Mara Winter");
    radarr_tagging(&r, false);
    let q = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Movie,
            603,
            None,
            NewRequest::default(),
        )
        .await
        .unwrap();
    sent(&r, &q).await;
    assert_eq!(r.fake.user_tags.lock().unwrap().as_slice(), [None]);
}

// WP-7: manager tools
#[tokio::test]
async fn managers_mark_a_request_available_or_not_and_see_how_many_wait() {
    let r = rig();
    let u = user(2);
    let a = r.svc.create(&u, tv_req(5, &[(1, 8), (2, 8)])).unwrap();
    let b = r.svc.create(&u, movie_req(6)).unwrap();
    assert_eq!(a.state, RequestState::Pending);
    // a plain user: 403 on both, and no count
    assert!(matches!(
        r.svc.mark_available(&u, a.id),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.mark_unavailable(&u, a.id),
        Err(EngineError::Forbidden)
    ));
    assert_eq!(r.svc.pending_all(&u).unwrap(), None);
    assert_eq!(r.svc.pending_all(&r.admin).unwrap(), Some(2));
    // a manager: available at once, seasons follow, the owner's request is no longer pending
    let before = events(&r);
    let m = r.svc.mark_available(&r.admin, a.id).unwrap();
    assert_eq!(m.state, RequestState::Available);
    assert!(m.seasons.iter().all(|s| s.state == RequestState::Available));
    assert_eq!(m.approved_by, Some(r.admin.id));
    assert_eq!(
        events(&r),
        before + 1,
        "one change event for the owner's notice"
    );
    assert_eq!(r.svc.pending_all(&r.admin).unwrap(), Some(1));
    // and back: approved again, seasons too; a declined one cannot be marked
    let back = r.svc.mark_unavailable(&r.admin, a.id).unwrap();
    assert_eq!(back.state, RequestState::Approved);
    assert!(
        back.seasons
            .iter()
            .all(|s| s.state == RequestState::Approved)
    );
    r.svc.decline(&r.admin, b.id, None).unwrap();
    assert!(matches!(
        r.svc.mark_available(&r.admin, b.id),
        Err(EngineError::Invalid { .. })
    ));
}

/// A series that comes in different releases: an administrator says that is all, and may take it back.
#[tokio::test]
async fn an_administrator_marks_a_request_as_complete_and_takes_it_back() {
    let r = rig();
    let u = user(2);
    let m = user(3);
    grant(&r, &m, |g| g.grant(RequestPerm::MANAGE_REQUESTS));
    let a = r.svc.create(&u, tv_req(5, &[(1, 8), (2, 8)])).unwrap();
    let mut a = r.svc.approve(&r.admin, a.id).unwrap();
    // One season is here, of the other something is missing for good.
    a.state = RequestState::PartiallyAvailable;
    a.seasons[0].state = RequestState::Available;
    a.seasons[1].state = RequestState::Processing;
    engine_domain::requests::RequestRepo::update(&r.store, &a).unwrap();
    for who in [&u, &m] {
        assert!(matches!(
            r.svc.complete(who, a.id),
            Err(EngineError::Forbidden)
        ));
        assert!(matches!(
            r.svc.not_complete(who, a.id),
            Err(EngineError::Forbidden)
        ));
    }
    assert!(
        r.svc.not_complete(&r.admin, a.id).is_err(),
        "nothing to undo"
    );
    let done = r.svc.complete(&r.admin, a.id).unwrap();
    assert_eq!(done.state, RequestState::Available);
    assert_eq!(r.svc.completed(std::slice::from_ref(&done)), [true]);
    // The library does not open it again.
    r.svc.evaluate_open().unwrap();
    assert_eq!(
        r.svc.get(&r.admin, a.id).unwrap().state,
        RequestState::Available
    );

    let back = r.svc.not_complete(&r.admin, a.id).unwrap();
    assert_eq!(back.state, RequestState::PartiallyAvailable);
    let seasons: Vec<_> = back.seasons.iter().map(|s| s.state).collect();
    assert_eq!(seasons, [RequestState::Available, RequestState::Processing]);
    assert_eq!(back.approved_by, a.approved_by);
    assert_eq!(r.svc.completed(std::slice::from_ref(&back)), [false]);
    assert!(r.svc.not_complete(&r.admin, a.id).is_err());

    // Asked for once more since: that request tells of it.
    r.svc.complete(&r.admin, a.id).unwrap();
    let mut again = a.clone();
    again.id = Id::from_bytes([77; 16]);
    again.state = RequestState::Approved;
    engine_domain::requests::RequestRepo::insert(&r.store, &again).unwrap();
    assert!(r.svc.not_complete(&r.admin, a.id).is_err());
    // What was declined is not complete.
    let b = r.svc.create(&u, movie_req(6)).unwrap();
    r.svc.decline(&r.admin, b.id, None).unwrap();
    assert!(r.svc.complete(&r.admin, b.id).is_err());
}

#[tokio::test]
async fn a_request_that_waits_says_when_it_was_last_searched_for() {
    let r = rig();
    radarr(&r);
    let q = r.svc.create(&r.admin, movie_req(603)).unwrap();
    assert_eq!(r.svc.searched_at(std::slice::from_ref(&q)), [None]);
    let mut q = sent(&r, &q).await;
    let at = *r.now.lock().unwrap();
    assert_eq!(r.svc.searched_at(std::slice::from_ref(&q)), [Some(at)]);
    q.progress = Some(4);
    assert_eq!(
        r.svc.searched_at(std::slice::from_ref(&q)),
        [None],
        "it loads"
    );
}

/// Delegates to the store; `get` and `approved` block the calling thread like a busy writer.
struct SlowRepo(Store);
impl engine_domain::requests::RequestRepo for SlowRepo {
    fn insert(&self, r: &engine_domain::requests::Request) -> engine_domain::Result<()> {
        self.0.insert(r)
    }
    fn update(&self, r: &engine_domain::requests::Request) -> engine_domain::Result<()> {
        self.0.update(r)
    }
    fn update_if_state(
        &self,
        r: &engine_domain::requests::Request,
        e: RequestState,
    ) -> engine_domain::Result<bool> {
        self.0.update_if_state(r, e)
    }
    fn set_progress(&self, id: Id, p: Option<u8>, at: i64) -> engine_domain::Result<bool> {
        self.0.set_progress(id, p, at)
    }
    fn insert_unique(
        &self,
        r: &engine_domain::requests::Request,
    ) -> engine_domain::Result<Option<engine_domain::requests::Request>> {
        self.0.insert_unique(r)
    }
    fn get(&self, id: Id) -> engine_domain::Result<engine_domain::requests::Request> {
        std::thread::sleep(std::time::Duration::from_millis(300));
        self.0.get(id)
    }
    fn delete(&self, id: Id) -> engine_domain::Result<()> {
        self.0.delete(id)
    }
    fn delete_if_state(&self, id: Id, e: RequestState) -> engine_domain::Result<bool> {
        self.0.delete_if_state(id, e)
    }
    fn hand_over(
        &self,
        id: Id,
        user: Id,
        seasons: &[u32],
        e: RequestState,
        now: i64,
    ) -> engine_domain::Result<bool> {
        self.0.hand_over(id, user, seasons, e, now)
    }
    fn list(
        &self,
        f: &RequestFilter,
    ) -> engine_domain::Result<Vec<engine_domain::requests::Request>> {
        self.0.list(f)
    }
    fn open(&self) -> engine_domain::Result<Vec<engine_domain::requests::Request>> {
        self.0.open()
    }
    fn approved(&self) -> engine_domain::Result<Vec<engine_domain::requests::Request>> {
        self.0.approved()
    }
    fn find_active(
        &self,
        k: RequestKind,
        t: i64,
        is4k: bool,
    ) -> engine_domain::Result<Option<engine_domain::requests::Request>> {
        self.0.find_active(k, t, is4k)
    }
    fn find_active_all(
        &self,
        k: RequestKind,
        t: i64,
        is4k: bool,
    ) -> engine_domain::Result<Vec<engine_domain::requests::Request>> {
        self.0.find_active_all(k, t, is4k)
    }
    fn count_since(&self, u: Id, k: RequestKind, s: i64) -> engine_domain::Result<u32> {
        self.0.count_since(u, k, s)
    }
    fn count_seasons_since(&self, u: Id, s: i64) -> engine_domain::Result<u32> {
        self.0.count_seasons_since(u, s)
    }
}

// A repository call that blocks must not park the runtime thread that polls `dispatch`.
#[tokio::test]
async fn dispatch_does_not_block_the_runtime_on_the_store() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    grant(&r, &maria, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    let a = r.svc.create(&maria, movie_req(603)).unwrap();
    let slow = Requests::new(RequestsConfig {
        repo: Arc::new(SlowRepo(r.store.clone())),
        arr: Arc::new(r.store.clone()),
        avail: Arc::new(r.store.clone()),
        settings: Arc::new(r.store.clone()),
        users: Arc::new(r.store.clone()),
        sink: Arc::clone(&r.sink) as Arc<dyn EventSink>,
        clock: Arc::new(|| 1_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(r.fake.clone()),
        discover: Some(Arc::new(Tmdb)),
    });
    let ticks = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let t2 = Arc::clone(&ticks);
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            t2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let _ = slow.dispatch(a.id).await;
    ticker.abort();
    assert!(
        ticks.load(std::sync::atomic::Ordering::Relaxed) >= 5,
        "the runtime thread was blocked by the store call"
    );
}

// The approve call and the loop meet: the title goes out once and the request does not read as failed.
#[tokio::test]
async fn a_request_sent_from_two_sides_at_once_reaches_radarr_once() {
    let r = rig();
    radarr(&r);
    let maria = user(2);
    grant(&r, &maria, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    let a = r.svc.create(&maria, movie_req(603)).unwrap();
    *r.fake.mode.lock().unwrap() = "slow";
    let (one, all) = tokio::join!(r.svc.dispatch(a.id), r.svc.dispatch_approved());
    all.unwrap();
    let one = one.unwrap();
    assert_eq!((one.state, one.error), (RequestState::Processing, None));
    assert_eq!(r.fake.added.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn two_requests_for_one_show_go_out_one_after_the_other() {
    let r = rig();
    sonarr(&r);
    let (maria, tom) = (user(2), user(3));
    for u in [&maria, &tom] {
        grant(&r, u, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    }
    let a = r.svc.create(&maria, tv_req(95396, &[(1, 9)])).unwrap();
    let b = r.svc.create(&tom, tv_req(95396, &[(2, 10)])).unwrap();
    *r.fake.mode.lock().unwrap() = "slow";
    let (a, b) = tokio::join!(r.svc.dispatch(a.id), r.svc.dispatch(b.id));
    for q in [a.unwrap(), b.unwrap()] {
        assert_eq!((q.state, q.error), (RequestState::Processing, None));
    }
    assert_eq!(r.fake.added.lock().unwrap().len(), 2);
}

// Sonarr has the show but does not watch the season yet: the request says so, never "processing", and is tried again.
#[tokio::test]
async fn a_season_sonarr_has_not_taken_over_does_not_read_as_processing() {
    let r = rig();
    sonarr(&r);
    let maria = user(2);
    grant(&r, &maria, |g| g.grant(RequestPerm::AUTO_APPROVE_ALL));
    let a = r.svc.create(&maria, tv_req(95396, &[(2, 10)])).unwrap();
    *r.fake.mode.lock().unwrap() = "unfinished";
    let held = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!(held.state, RequestState::Approved);
    assert_eq!(held.error.as_deref(), Some("Staffel 2 noch nicht"));
    *r.fake.mode.lock().unwrap() = "ok";
    assert_eq!(r.svc.dispatch_approved().await.unwrap(), 1);
    let sent = r.svc.dispatch(a.id).await.unwrap();
    assert_eq!((sent.state, sent.error), (RequestState::Processing, None));
}

/// Looks until the request has left "approved" or carries a note, as an app does.
async fn outcome(r: &Rig, id: Id) -> engine_domain::requests::Request {
    for _ in 0..500 {
        let q = r.svc.get(&r.admin, id).unwrap();
        if q.state != RequestState::Approved || q.error.is_some() {
            return q;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the request is stuck without a word");
}

// The answer comes with the stored approval; the round and a second click meanwhile send nothing twice.
#[tokio::test]
async fn a_send_behind_the_answer_reaches_radarr_once_and_tells_the_state() {
    let r = rig();
    radarr(&r);
    *r.fake.mode.lock().unwrap() = "slow";
    let q = r
        .svc
        .request_title(
            &r.admin,
            RequestKind::Movie,
            603,
            None,
            NewRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!((q.state, q.error.clone()), (RequestState::Approved, None));
    assert!(r.fake.added.lock().unwrap().is_empty(), "nobody waited");
    let before = changed_events(&r, q.id);
    r.svc.send_soon(&q);
    r.svc.dispatch_approved().await.unwrap();
    let done = outcome(&r, q.id).await;
    assert_eq!((done.state, done.error), (RequestState::Processing, None));
    r.svc.dispatch_approved().await.unwrap();
    assert_eq!(r.fake.added.lock().unwrap().len(), 1);
    assert_eq!(changed_events(&r, q.id), before + 1);
}

#[tokio::test]
async fn a_send_that_fails_behind_the_answer_is_told_on_the_request() {
    let r = rig();
    radarr(&r);
    *r.fake.mode.lock().unwrap() = "refuse";
    let a = r.svc.create(&user(2), movie_req(603)).unwrap();
    let a = r.svc.approve(&r.admin, a.id).unwrap();
    r.svc.send_soon(&a);
    let got = outcome(&r, a.id).await;
    assert_eq!(got.state, RequestState::Failed);
    assert!(got.error.unwrap().contains("Path is invalid"));

    // Out of reach: it says so, and so does the next one that finds the service resting.
    *r.fake.mode.lock().unwrap() = "net";
    for tmdb in [604, 605] {
        let q = r.svc.create(&user(2), movie_req(tmdb)).unwrap();
        let q = r.svc.approve(&r.admin, q.id).unwrap();
        r.svc.send_soon(&q);
        let got = outcome(&r, q.id).await;
        assert_eq!(got.state, RequestState::Approved);
        assert!(got.error.unwrap().contains("nicht erreichbar"));
    }
    // Back again: the round sends both.
    *r.fake.mode.lock().unwrap() = "ok";
    *r.now.lock().unwrap() += 31_000;
    assert_eq!(r.svc.dispatch_approved().await.unwrap(), 2);
}

// The server went down between the approval and the send.
#[tokio::test]
async fn an_approval_nobody_sent_goes_out_with_the_next_round() {
    let r = rig();
    radarr(&r);
    let a = r.svc.create(&user(2), movie_req(603)).unwrap();
    r.svc.approve(&r.admin, a.id).unwrap();
    assert_eq!(r.svc.dispatch_approved().await.unwrap(), 1);
    let got = r.svc.get(&r.admin, a.id).unwrap();
    assert_eq!((got.state, got.error), (RequestState::Processing, None));
}

// Several sends that fail together count as one failure: the wait stays at 30 s.
#[tokio::test]
async fn sends_that_fail_together_do_not_add_up_in_the_backoff() {
    let r = rig();
    radarr(&r);
    let mut ids = Vec::new();
    for tmdb in 1..=5 {
        let q = r.svc.create(&user(2), movie_req(tmdb)).unwrap();
        r.svc.approve(&r.admin, q.id).unwrap();
        ids.push(q.id);
    }
    *r.fake.mode.lock().unwrap() = "timeout";
    let s = &r.svc;
    let _ = tokio::join!(
        s.dispatch(ids[0]),
        s.dispatch(ids[1]),
        s.dispatch(ids[2]),
        s.dispatch(ids[3]),
        s.dispatch(ids[4])
    );
    *r.fake.mode.lock().unwrap() = "ok";
    *r.now.lock().unwrap() += 31_000;
    assert_eq!(r.svc.dispatch_approved().await.unwrap(), 5);
}

// The limit came after the wishes: what is above it, or has no known rating, is not shown. Nothing is
// deleted, and who decides about requests sees everything.
#[test]
fn an_age_limit_hides_own_older_wishes_and_gives_them_back() {
    use engine_domain::requests::{TitleRatingRepo, WatchTitle, WatchlistRepo};
    let r = rig();
    let kid = user(2);
    ensure_user(&r, &kid);
    let within = Policy {
        parental_rating: Some("6".into()),
        ..Policy::default()
    };
    let mut ids = Vec::new();
    // Film 1 is above the limit, 2 and 4 are within it, nobody knows the rating of 3.
    for (tmdb, rating) in [(1, Some("18")), (2, Some("0")), (3, None), (4, Some("6"))] {
        *r.now.lock().unwrap() += 1_000;
        ids.push(r.svc.create(&kid, movie_req(tmdb)).unwrap().id);
        let w = WatchTitle {
            user_id: kid.id,
            kind: RequestKind::Movie,
            tmdb_id: 100 + tmdb,
            title: format!("Film {tmdb}"),
            year: None,
            poster: None,
            created_at: *r.now.lock().unwrap(),
            request_id: None,
        };
        WatchlistRepo::add(&r.store, &w).unwrap();
        if let Some(rating) = rating {
            for id in [tmdb, 100 + tmdb] {
                TitleRatingRepo::set_rating(&r.store, RequestKind::Movie, id, rating).unwrap();
            }
        }
    }
    let page = |who: &Actor, p: &Policy, limit, offset| -> Vec<i64> {
        let f = RequestFilter {
            limit,
            offset,
            ..RequestFilter::default()
        };
        let rows = r.svc.list_within(who, p, f).unwrap();
        rows.iter().filter_map(|q| q.tmdb_id).collect()
    };
    let watched = |p: &Policy| -> Vec<i64> {
        let rows = r.svc.watchlist_within(&kid, p).unwrap();
        rows.iter().map(|w| w.tmdb_id).collect()
    };
    let free = Policy::default();
    assert_eq!(page(&kid, &free, 50, 0), [4, 3, 2, 1]);

    assert_eq!(page(&kid, &within, 50, 0), [4, 2]);
    // A page counts only what is shown.
    assert_eq!(page(&kid, &within, 1, 0), [4]);
    assert_eq!(page(&kid, &within, 1, 1), [2]);
    assert!(page(&kid, &within, 1, 2).is_empty());
    assert_eq!(watched(&within), [104, 102]);
    let one = |id| r.svc.get_within(&kid, &within, id).is_ok();
    assert_eq!(
        [one(ids[0]), one(ids[1]), one(ids[2])],
        [false, true, false]
    );

    assert_eq!(page(&r.admin, &within, 50, 0).len(), 4);
    assert_eq!(page(&kid, &free, 50, 0).len(), 4);
    assert_eq!(watched(&free).len(), 4);
}

/// Settings that approve the request the moment its owner's rights are read: an admin who was
/// faster than the withdrawal by a blink.
struct ApprovesMeanwhile(Store, Id);
impl engine_domain::SettingRepo for ApprovesMeanwhile {
    fn get(&self, key: &str) -> engine_domain::Result<Option<serde_json::Value>> {
        use engine_domain::requests::RequestRepo;
        if key.starts_with("requests.rights.")
            && let Ok(mut r) = RequestRepo::get(&self.0, self.1)
        {
            r.state = RequestState::Approved;
            RequestRepo::update(&self.0, &r)?;
        }
        engine_domain::SettingRepo::get(&self.0, key)
    }
    fn set(&self, key: &str, value: serde_json::Value, now: i64) -> engine_domain::Result<()> {
        engine_domain::SettingRepo::set(&self.0, key, value, now)
    }
    fn list(&self) -> engine_domain::Result<Vec<(String, serde_json::Value)>> {
        engine_domain::SettingRepo::list(&self.0)
    }
    fn remove(&self, key: &str) -> engine_domain::Result<()> {
        engine_domain::SettingRepo::remove(&self.0, key)
    }
}

/// The owner may withdraw a request nobody acted on yet. Approved in the same moment it stays, or
/// the film arrives and nobody can see where it came from.
#[tokio::test]
async fn a_withdrawal_does_not_take_a_request_approved_in_the_same_moment() {
    let r = rig();
    let u = user(2);
    let q = r.svc.create(&u, movie_req(7)).unwrap();
    assert_eq!(q.state, RequestState::Pending);
    let racing = Requests::new(RequestsConfig {
        repo: Arc::new(r.store.clone()),
        arr: Arc::new(r.store.clone()),
        avail: Arc::new(r.store.clone()),
        settings: Arc::new(ApprovesMeanwhile(r.store.clone(), q.id)),
        users: Arc::new(r.store.clone()),
        sink: Arc::clone(&r.sink) as Arc<dyn EventSink>,
        clock: Arc::new(|| 1_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(r.fake.clone()),
        discover: Some(Arc::new(Tmdb)),
    });
    assert!(matches!(
        racing.delete(&u, q.id),
        Err(EngineError::Forbidden)
    ));
    assert_eq!(
        r.svc.get(&r.admin, q.id).unwrap().state,
        RequestState::Approved
    );
    // One that still waits goes as before.
    let other = r.svc.create(&u, movie_req(8)).unwrap();
    r.svc.delete(&u, other.id).unwrap();
    assert!(r.svc.get(&r.admin, other.id).is_err());
}
