//! Music requests fetched through the admin's own Prowlarr and SABnzbd: the clients against
//! recorded-shape answers (no network), and the whole flow (search, addurl, queue, history,
//! import, quarantine, the slskd -> Usenet order) against fake connectors, a real database and
//! real folders.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::music_requests::{
    AlbumFut, AlbumTracks, MusicAlbumInfo, MusicAvailabilityRepo, MusicRequestKind,
};
use engine_domain::requests::RequestState;
use engine_domain::{Id, LibraryKind, LibraryRepo, NewLibrary, SettingRepo};
use engine_requests::arr::{ArrError, Fut};
use engine_requests::crypto::Seal;
use engine_requests::prowlarr::{
    ProwlarrApi, ProwlarrClient, ProwlarrConnector, ProwlarrStatus, Release,
};
use engine_requests::sabnzbd::{
    HistorySlot, Outcome, QueueSlot, SabApi, SabClient, SabConnector, SabStatus,
};
use engine_requests::slskd::{
    Enqueued, PeerResponse, SlskdApi, SlskdConnector, SlskdStatus, Transfer,
};
use engine_requests::{
    Actor, ImportTrigger, MusicRequests, MusicRequestsConfig, NewMusicRequest, SlskdInput,
    UsenetInput, UsenetProbeInput,
};
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport, MockTransport, Url};

const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const NOW: i64 = 1_764_633_600_000;
const PKEY: &str = "prowlarr-key-1234567890";
const SKEY: &str = "sab-secret-key-0123456789";
const MB: u64 = 1024 * 1024;
const DAY: i64 = 86_400_000;

// ---- the clients ----

/// Records every address and answers by the `mode` parameter, like SABnzbd's one endpoint.
struct Sab(Mutex<Vec<Url>>);

impl HttpTransport for Sab {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        self.0.lock().unwrap().push(req.url.clone());
        let q: std::collections::HashMap<String, String> = req
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if q.get("apikey").map(String::as_str) != Some(SKEY) {
            return Ok(HttpResponse::new(
                200,
                r#"{"status": false, "error": "API Key Incorrect"}"#,
            ));
        }
        let body = match q["mode"].as_str() {
            "version" => r#"{"version":"4.2.3"}"#,
            "addurl" => r#"{"status": true, "nzo_ids": ["SABnzbd_nzo_abc"]}"#,
            "queue" if q.contains_key("name") => r#"{"status": true}"#,
            "queue" => {
                r#"{"queue":{"slots":[{"nzo_id":"SABnzbd_nzo_abc","filename":"Radiohead - OK Computer","status":"Downloading","percentage":"42"}]}}"#
            }
            "history" if q.contains_key("name") => r#"{"status": true}"#,
            "history" => {
                r#"{"history":{"slots":[
                {"nzo_id":"n1","name":"A","status":"Completed","storage":"/data/complete/music/A"},
                {"nzo_id":"n2","name":"B","status":"Failed","fail_message":"Aborted, cannot be completed","storage":""},
                {"nzo_id":"n3","name":"C","status":"Extracting","storage":""}]}}"#
            }
            _ => "{}",
        };
        Ok(HttpResponse::new(200, body))
    }
}

#[tokio::test]
async fn sabnzbd_client_adds_the_key_per_call_and_reads_queue_and_history() {
    let base = Url::parse("http://192.168.1.5:8080/sabnzbd").unwrap();
    let c = SabClient::new(Sab(Mutex::new(Vec::new())), base.clone(), SKEY);
    assert!(!base.as_str().contains(SKEY), "the base address has no key");
    assert_eq!(c.status().await.unwrap().version, "4.2.3");
    let nzo = c
        .add_url(
            "http://prowlarr:9696/1/download?apikey=x&link=y",
            "Radiohead - OK Computer",
            "music",
        )
        .await
        .unwrap();
    assert_eq!(nzo, "SABnzbd_nzo_abc");
    let q = c.queue().await.unwrap();
    assert_eq!(
        (q[0].nzo_id.as_str(), q[0].percent),
        ("SABnzbd_nzo_abc", 42)
    );
    let h = c.history().await.unwrap();
    assert_eq!(h[0].outcome, Outcome::Completed);
    assert_eq!(h[0].storage, "/data/complete/music/A");
    assert!(matches!(&h[1].outcome, Outcome::Failed(w) if w.contains("Aborted")));
    assert_eq!(h[2].outcome, Outcome::Working);
    c.remove("SABnzbd_nzo_abc").await.unwrap();
    let seen = c.transport().0.lock().unwrap().clone();
    let add = seen
        .iter()
        .find(|u| u.query().is_some_and(|q| q.contains("mode=addurl")))
        .unwrap();
    assert_eq!(add.path(), "/sabnzbd/api");
    let pairs: Vec<(String, String)> = add
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("cat".into(), "music".into())));
    assert!(pairs.contains(&("nzbname".into(), "Radiohead - OK Computer".into())));
    assert!(seen.iter().all(|u| u.query().unwrap().contains("apikey=")));
    // A wrong key is the plain "refused", from SABnzbd's 200 answer.
    let bad = SabClient::new(Sab(Mutex::new(Vec::new())), base, "wrong");
    assert_eq!(bad.queue().await.unwrap_err(), ArrError::Unauthorized);
}

#[tokio::test]
async fn prowlarr_client_searches_audio_and_keeps_usenet_hits_only() {
    let t = MockTransport::new().route(
        "/api/v1/search",
        200,
        r#"[
          {"guid":"g1","title":"Radiohead - OK Computer FLAC","size":314572800,"indexer":"nzb.su","protocol":"usenet","downloadUrl":"http://p:9696/1/download?link=a"},
          {"guid":"g2","title":"Radiohead - OK Computer","size":1,"protocol":"torrent","downloadUrl":"http://p/x"},
          {"guid":"g3","title":"no link","protocol":"usenet"}
        ]"#,
    );
    let c = ProwlarrClient::new(t, Url::parse("http://192.168.1.5:9696").unwrap(), PKEY);
    let r = c.search("radiohead ok computer").await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].guid.as_str(), r[0].size), ("g1", 314_572_800));
    let sent = c.transport().last_request().unwrap();
    assert_eq!(sent.header("X-Api-Key"), Some(PKEY));
    let q = sent.url.query().unwrap();
    assert!(
        q.contains("categories=3000") && q.contains("query=radiohead+ok+computer"),
        "{q}"
    );
    assert!(
        !q.contains(PKEY),
        "the Prowlarr key travels in the header only"
    );
}

// ---- fakes ----

#[derive(Default)]
pub(super) struct PCalls {
    searches: Vec<String>,
    pub(super) answers: VecDeque<Result<Vec<Release>, ArrError>>,
}

#[derive(Clone, Default)]
pub(super) struct FakeProwlarr(pub(super) Arc<Mutex<PCalls>>);

impl ProwlarrConnector for FakeProwlarr {
    fn connect(&self, _: &str, _: &str) -> Result<Box<dyn ProwlarrApi>, ArrError> {
        Ok(Box::new(self.clone()))
    }
}

impl ProwlarrApi for FakeProwlarr {
    fn status(&self) -> Fut<'_, ProwlarrStatus> {
        Box::pin(async {
            Ok(ProwlarrStatus {
                version: "1.30".into(),
            })
        })
    }
    fn search(&self, text: &str) -> Fut<'_, Vec<Release>> {
        let mut c = self.0.lock().unwrap();
        c.searches.push(text.into());
        let r = c.answers.pop_front().unwrap_or(Ok(Vec::new()));
        Box::pin(async move { r })
    }
}

#[derive(Default)]
pub(super) struct SCalls {
    pub(super) added: Vec<(String, String, String)>,
    queue: Vec<QueueSlot>,
    history: Vec<HistorySlot>,
    removed: Vec<String>,
}

#[derive(Clone, Default)]
pub(super) struct FakeSab(pub(super) Arc<Mutex<SCalls>>);

impl SabConnector for FakeSab {
    fn connect(&self, _: &str, _: &str) -> Result<Box<dyn SabApi>, ArrError> {
        Ok(Box::new(self.clone()))
    }
}

impl SabApi for FakeSab {
    fn status(&self) -> Fut<'_, SabStatus> {
        Box::pin(async {
            Ok(SabStatus {
                version: "4.2".into(),
            })
        })
    }
    fn add_url(&self, url: &str, name: &str, category: &str) -> Fut<'_, String> {
        let mut c = self.0.lock().unwrap();
        c.added.push((url.into(), name.into(), category.into()));
        let id = format!("nzo{}", c.added.len());
        Box::pin(async move { Ok(id) })
    }
    fn queue(&self) -> Fut<'_, Vec<QueueSlot>> {
        let q = self.0.lock().unwrap().queue.clone();
        Box::pin(async move { Ok(q) })
    }
    fn history(&self) -> Fut<'_, Vec<HistorySlot>> {
        let h = self.0.lock().unwrap().history.clone();
        Box::pin(async move { Ok(h) })
    }
    fn remove(&self, id: &str) -> Fut<'_, ()> {
        let mut c = self.0.lock().unwrap();
        c.removed.push(id.into());
        c.queue.retain(|q| q.nzo_id != id);
        c.history.retain(|h| h.nzo_id != id);
        Box::pin(async { Ok(()) })
    }
}

impl FakeSab {
    fn queue_at(&self, nzo: &str, pct: u32) {
        self.0.lock().unwrap().queue = vec![QueueSlot {
            nzo_id: nzo.into(),
            name: "x".into(),
            status: "Downloading".into(),
            percent: pct,
        }];
    }
    fn finish(&self, nzo: &str, outcome: Outcome, storage: &str) {
        let mut c = self.0.lock().unwrap();
        c.queue.clear();
        c.history = vec![HistorySlot {
            nzo_id: nzo.into(),
            name: "x".into(),
            outcome,
            storage: storage.into(),
        }];
    }
}

/// A slskd that never finds anything.
#[derive(Clone, Default)]
struct EmptySlskd(Arc<AtomicUsize>);

impl SlskdConnector for EmptySlskd {
    fn connect(&self, _: &str, _: &str) -> Result<Box<dyn SlskdApi>, ArrError> {
        Ok(Box::new(self.clone()))
    }
}

impl SlskdApi for EmptySlskd {
    fn status(&self) -> Fut<'_, SlskdStatus> {
        Box::pin(async {
            Ok(SlskdStatus {
                version: "0".into(),
                connected: true,
                logged_in: true,
                username: None,
            })
        })
    }
    fn search(&self, _: &str) -> Fut<'_, Vec<PeerResponse>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Vec::new()) })
    }
    fn enqueue(&self, _: &str, _: &[(String, u64)]) -> Fut<'_, Enqueued> {
        Box::pin(async { Ok(Enqueued::default()) })
    }
    fn downloads(&self, _: &str) -> Fut<'_, Vec<Transfer>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn cancel(&self, _: &str, _: &str) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub(crate) struct Albums;
impl MusicAlbumInfo for Albums {
    fn track_facts(
        &self,
        _: &str,
    ) -> engine_domain::music_requests::CatalogAnswer<
        '_,
        Option<engine_domain::music_requests::TrackFacts>,
    > {
        Box::pin(async { Ok(None) })
    }
    fn tracks(&self, _: &str) -> AlbumFut<'_> {
        Box::pin(async {
            Ok(Some(AlbumTracks {
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
                year: Some(1997),
                track_count: 12,
                total_ms: 3_203_000,
            }))
        })
    }
}

#[derive(Default)]
/// (what was scanned, the disk of the library is away)
pub(crate) struct Ingest(pub(crate) Mutex<Vec<PathBuf>>, pub(crate) AtomicBool);
impl ImportTrigger for Ingest {
    fn ready(&self, _: &std::path::Path) -> bool {
        !self.1.load(Ordering::SeqCst)
    }
    fn scan(&self, folder: PathBuf) {
        self.0.lock().unwrap().push(folder);
    }
}

/// (the library holds everything, it has read every import)
pub(crate) struct Have(pub(crate) AtomicBool, pub(crate) AtomicBool);
impl MusicAvailabilityRepo for Have {
    fn songs_missed(&self) -> engine_domain::Result<Vec<(String, Option<String>)>> {
        Ok(Vec::new())
    }
    fn album_files(&self, _: &str) -> engine_domain::Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }
    fn album_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(self.0.load(Ordering::SeqCst))
    }
    fn artist_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(false)
    }
    fn track_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(false)
    }
    fn link_imported(
        &self,
        files: &[PathBuf],
        _: MusicRequestKind,
        _: &str,
        _: i64,
    ) -> engine_domain::Result<bool> {
        assert!(!files.is_empty() && files.iter().all(|f| f.is_file()));
        Ok(self.1.load(Ordering::SeqCst))
    }
}

struct FakeProbe {
    ms: i64,
}
impl engine_domain::HeaderProbe for FakeProbe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }
    fn probe(
        &self,
        _: &std::path::Path,
        _: engine_domain::ProbeBudget,
    ) -> Result<engine_domain::Tier1Info, engine_domain::ProbeError> {
        Ok(engine_domain::Tier1Info {
            container: "flac".into(),
            duration_ms: Some(self.ms),
            bitrate: None,
            streams: vec![],
            tags: None,
        })
    }
}

// ---- the rig ----

struct Rig {
    store: Store,
    music: MusicRequests,
    prowlarr: FakeProwlarr,
    sab: FakeSab,
    slskd: EmptySlskd,
    ingest: Arc<Ingest>,
    have: Arc<Have>,
    clock: Arc<AtomicI64>,
    admin: Actor,
    root: PathBuf,
    complete: PathBuf,
    work: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

fn rig(with_slskd: bool, probe: Option<i64>) -> Rig {
    static N: AtomicUsize = AtomicUsize::new(0);
    let work = std::env::temp_dir().join(format!(
        "swiftly-usenet-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let root = work.join("music");
    let complete = work.join("complete");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(complete.join("music")).unwrap();
    let store = Store::new();
    store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap();
    let clock = Arc::new(AtomicI64::new(NOW));
    let (prowlarr, sab, slskd) = (
        FakeProwlarr::default(),
        FakeSab::default(),
        EmptySlskd::default(),
    );
    let ingest = Arc::new(Ingest::default());
    let have = Arc::new(Have(AtomicBool::new(false), AtomicBool::new(false)));
    let mut music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new({
            let c = Arc::clone(&clock);
            move || c.load(Ordering::SeqCst)
        }),
    });
    if with_slskd {
        music = music.with_slskd(
            Arc::new(slskd.clone()),
            Seal::new(b"test-master-key"),
            Arc::clone(&have) as Arc<dyn MusicAvailabilityRepo>,
            Arc::new(Albums),
            Arc::clone(&ingest) as Arc<dyn ImportTrigger>,
        );
    }
    music = music.with_usenet(
        Arc::new(prowlarr.clone()),
        Arc::new(sab.clone()),
        Seal::new(b"test-master-key"),
        Arc::clone(&have) as Arc<dyn MusicAvailabilityRepo>,
        Arc::new(Albums),
        Arc::clone(&ingest) as Arc<dyn ImportTrigger>,
    );
    if let Some(ms) = probe {
        music = music.with_usenet_verify(Arc::new(FakeProbe { ms }));
    }
    Rig {
        store,
        music,
        prowlarr,
        sab,
        slskd,
        ingest,
        have,
        clock,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
        root,
        complete,
        work,
    }
}

fn input(r: &Rig) -> UsenetInput {
    UsenetInput {
        prowlarr_url: "http://192.168.1.5:9696".into(),
        prowlarr_api_key: Some(PKEY.into()),
        sab_url: "http://192.168.1.5:8080/sabnzbd".into(),
        sab_api_key: Some(SKEY.into()),
        complete_dir: r.complete.to_string_lossy().into_owned(),
        category: None,
        formats: None,
        after_tries: None,
        enabled: None,
    }
}

fn connect(r: &Rig) {
    r.music.usenet_save(&r.admin, input(r)).unwrap();
}

fn request(r: &Rig) -> Id {
    let q = r
        .music
        .create(
            &r.admin,
            NewMusicRequest {
                kind: MusicRequestKind::Album,
                mbid: ALBUM.into(),
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
            },
        )
        .unwrap();
    assert_eq!(q.state, RequestState::Approved);
    q.id
}

fn state(r: &Rig, id: Id) -> RequestState {
    r.music.get(&r.admin, id).unwrap().state
}

fn note(r: &Rig, id: Id) -> String {
    r.music.get(&r.admin, id).unwrap().error.unwrap_or_default()
}

pub(super) fn release(guid: &str, title: &str, size_mb: u64) -> Release {
    Release {
        guid: guid.into(),
        title: title.into(),
        size: size_mb * MB,
        download_url: format!("http://prowlarr:9696/1/download?link={guid}"),
        indexer: "nzb.su".into(),
    }
}

fn answer(r: &Rig, list: Vec<Release>) {
    r.prowlarr.0.lock().unwrap().answers.push_back(Ok(list));
}

/// What SABnzbd would have written: 12 tracks and a cover.
fn write_complete(r: &Rig, folder: &str) {
    let dir = r.complete.join("music").join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 1..=12 {
        std::fs::write(dir.join(format!("{i:02} Track.flac")), b"x").unwrap();
    }
    std::fs::write(dir.join("cover.jpg"), b"jpg").unwrap();
    std::fs::write(dir.join("release.nfo"), b"nfo").unwrap();
}

#[tokio::test]
async fn an_album_goes_from_approved_to_available_through_usenet() {
    let r = rig(false, None);
    connect(&r);
    let id = request(&r);
    answer(
        &r,
        vec![
            release("mp3", "Radiohead - OK Computer (1997) MP3 320", 110),
            release("flac", "Radiohead - OK Computer 1997 FLAC", 300),
            release("other", "Radiohead - Kid A FLAC", 300),
        ],
    );
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!((run.adopted, run.searched, run.grabbed), (1, 1, 1));
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(
        r.prowlarr.0.lock().unwrap().searches,
        vec!["radiohead ok computer"]
    );
    let added = r.sab.0.lock().unwrap().added.clone();
    assert_eq!(added.len(), 1);
    assert!(
        added[0].0.ends_with("link=flac"),
        "FLAC comes first: {}",
        added[0].0
    );
    let (name, mark) = added[0].1.rsplit_once(" - ").unwrap();
    assert_eq!(
        (name, added[0].2.as_str()),
        ("Radiohead - OK Computer", "music")
    );
    assert!(
        mark.len() == 16 && mark.bytes().all(|b| b.is_ascii_hexdigit()),
        "every order has a name of its own: {mark}"
    );
    assert!(
        note(&r, id).contains("(flac) through SABnzbd"),
        "{}",
        note(&r, id)
    );
    // Still downloading: nothing moves.
    r.sab.queue_at("nzo1", 40);
    assert_eq!(r.music.usenet_run().await.unwrap().imported, 0);
    let percent = || {
        let rows = r
            .music
            .list(
                &r.admin,
                engine_domain::music_requests::MusicRequestFilter::default(),
            )
            .unwrap();
        r.music.percent(&rows).get(&id).copied()
    };
    assert_eq!(percent(), Some(40));
    // SABnzbd finished and wrote the folder.
    r.sab.finish(
        "nzo1",
        Outcome::Completed,
        "/data/complete/music/Radiohead - OK Computer",
    );
    write_complete(&r, "Radiohead - OK Computer");
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!(run.imported, 1);
    assert_eq!(percent(), None, "nothing is downloading any more");
    let dest = r
        .root
        .join("Swiftly Import")
        .join("Radiohead - OK Computer");
    assert_eq!(
        std::fs::read_dir(&dest).unwrap().count(),
        13,
        "12 tracks and the cover"
    );
    assert!(!r.complete.join("music/Radiohead - OK Computer").exists());
    assert_eq!(*r.ingest.0.lock().unwrap(), vec![dest]);
    assert_eq!(
        r.sab.0.lock().unwrap().removed,
        vec!["nzo1"],
        "SABnzbd's history is cleaned"
    );
    assert_eq!(state(&r, id), RequestState::Processing);
    // The library has the album now.
    r.have.0.store(true, Ordering::SeqCst);
    assert_eq!(r.music.usenet_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    assert!(r.music.usenet_wanted(&r.admin).unwrap().is_empty());
}

#[tokio::test]
async fn nothing_found_waits_and_a_failed_download_bans_that_release() {
    let r = rig(false, None);
    connect(&r);
    let id = request(&r);
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!((run.searched, run.grabbed), (1, 0));
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert_eq!(
        (w[0].stage, w[0].reason.as_str(), w[0].attempts),
        ("wanted", "no_results", 1)
    );
    assert!(note(&r, id).contains("try 1"));
    // Not before the pause is over.
    assert_eq!(r.music.usenet_run().await.unwrap().searched, 0);
    r.clock.fetch_add(31 * 60_000, Ordering::SeqCst);
    let two = || {
        vec![
            release("a", "Radiohead - OK Computer FLAC", 300),
            release("b", "Radiohead - OK Computer FLAC Remaster Edition", 320),
        ]
    };
    answer(&r, two());
    assert_eq!(r.music.usenet_run().await.unwrap().grabbed, 1);
    assert!(r.sab.0.lock().unwrap().added[0].0.ends_with("link=a"));
    r.sab.finish("nzo1", Outcome::Failed("Aborted".into()), "");
    r.music.usenet_run().await.unwrap();
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert_eq!(
        (w[0].stage, w[0].reason.as_str()),
        ("wanted", "download_failed")
    );
    r.clock.fetch_add(2 * 60 * 60_000, Ordering::SeqCst);
    answer(&r, two());
    assert_eq!(r.music.usenet_run().await.unwrap().grabbed, 1);
    assert!(
        r.sab.0.lock().unwrap().added[1].0.ends_with("link=b"),
        "the failed release is not taken again"
    );
}

#[tokio::test]
async fn a_download_that_is_not_the_album_goes_to_quarantine() {
    let r = rig(false, Some(100_000));
    connect(&r);
    let id = request(&r);
    answer(&r, vec![release("a", "Radiohead - OK Computer FLAC", 300)]);
    r.music.usenet_run().await.unwrap();
    r.sab.finish(
        "nzo1",
        Outcome::Completed,
        "/data/complete/music/Radiohead - OK Computer",
    );
    write_complete(&r, "Radiohead - OK Computer");
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!(run.imported, 0);
    assert!(r.ingest.0.lock().unwrap().is_empty(), "nothing was scanned");
    assert!(
        !r.root.join("Swiftly Import").exists(),
        "nothing entered the library"
    );
    let q = r.music.usenet_quarantine(&r.admin).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!((q[0].reason.as_str(), q[0].files), ("wrong_length", 12));
    assert_eq!(q[0].title, "OK Computer");
    assert!(
        r.complete
            .join("Swiftly Quarantine")
            .join(&q[0].id)
            .is_dir()
    );
    assert!(note(&r, id).starts_with("Quarantined"), "{}", note(&r, id));
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert_eq!(
        (w[0].stage, w[0].reason.as_str()),
        ("wanted", "quarantined")
    );
    // The same release is not taken again.
    r.clock.fetch_add(2 * 60 * 60_000, Ordering::SeqCst);
    answer(&r, vec![release("a", "Radiohead - OK Computer FLAC", 300)]);
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!(run.grabbed, 0);
}

/// Runs one download into quarantine; returns the request and the quarantine id.
async fn quarantined(r: &Rig) -> (Id, String) {
    connect(r);
    let id = request(r);
    answer(r, vec![release("a", "Radiohead - OK Computer FLAC", 300)]);
    r.music.usenet_run().await.unwrap();
    r.sab.finish(
        "nzo1",
        Outcome::Completed,
        "/data/complete/music/Radiohead - OK Computer",
    );
    write_complete(r, "Radiohead - OK Computer");
    r.music.usenet_run().await.unwrap();
    let q = r.music.usenet_quarantine(&r.admin).unwrap();
    (id, q[0].id.clone())
}

#[tokio::test]
async fn a_released_quarantine_folder_enters_the_library_and_a_deleted_one_is_gone() {
    let r = rig(false, Some(100_000));
    let (id, qid) = quarantined(&r).await;
    let dir = r.complete.join("Swiftly Quarantine").join(&qid);
    assert!(dir.is_dir());
    let nobody = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    assert!(r.music.usenet_quarantine_release(&nobody, &qid).is_err());
    assert!(r.music.usenet_quarantine_release(&r.admin, "../x").is_err());
    r.music.usenet_quarantine_release(&r.admin, &qid).unwrap();
    assert!(!dir.exists());
    assert!(r.root.join("Swiftly Import").join(&qid).is_dir());
    assert_eq!(r.ingest.0.lock().unwrap().len(), 1, "the scan started");
    assert!(r.music.usenet_quarantine(&r.admin).unwrap().is_empty());
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert_eq!(w[0].stage, "imported");
    assert_eq!(state(&r, id), RequestState::Processing);

    let r = rig(false, Some(100_000));
    let (_, qid) = quarantined(&r).await;
    let dir = r.complete.join("Swiftly Quarantine").join(&qid);
    r.music.usenet_quarantine_delete(&r.admin, &qid).unwrap();
    assert!(!dir.exists());
    assert!(r.music.usenet_quarantine(&r.admin).unwrap().is_empty());
    assert!(r.music.usenet_quarantine_delete(&r.admin, &qid).is_err());
}

#[tokio::test]
async fn retry_and_cancel_reach_a_usenet_job() {
    let r = rig(false, Some(100_000));
    let (id, _) = quarantined(&r).await;
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert!(w[0].next_attempt_at.unwrap() > NOW);
    r.music.usenet_wanted_retry(&r.admin, id).unwrap();
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert_eq!(w[0].next_attempt_at, Some(NOW));
    r.music.usenet_wanted_cancel(&r.admin, id).await.unwrap();
    assert!(r.music.usenet_wanted(&r.admin).unwrap().is_empty());
    assert_eq!(state(&r, id), RequestState::Failed);
    assert_eq!(note(&r, id), "Cancelled by an admin");
    assert!(r.music.usenet_wanted_cancel(&r.admin, id).await.is_err());
}

#[tokio::test]
async fn usenet_takes_over_after_slskd_came_back_empty_three_times() {
    let r = rig(true, None);
    r.music
        .slskd_save(
            &r.admin,
            SlskdInput {
                url: "http://192.168.1.5:5030".into(),
                api_key: Some("slskd-key-1234567890".into()),
                downloads_dir: r.complete.to_string_lossy().into_owned(),
                mode: None,
                formats: None,
                min_speed_kib: None,
                enabled: None,
            },
        )
        .unwrap();
    connect(&r);
    let id = request(&r);
    // While slskd is connected, Usenet does not take approved albums itself.
    assert_eq!(r.music.usenet_run().await.unwrap().adopted, 0);
    assert_eq!(state(&r, id), RequestState::Approved);
    for _ in 1..=2 {
        r.music.slskd_run().await.unwrap();
        assert_eq!(r.music.usenet_run().await.unwrap().adopted, 0, "not yet");
        r.clock.fetch_add(DAY, Ordering::SeqCst);
    }
    r.music.slskd_run().await.unwrap();
    assert_eq!(
        r.slskd.0.load(Ordering::SeqCst),
        3,
        "slskd searched three times"
    );
    assert_eq!(r.music.wanted_list(&r.admin).unwrap()[0].attempts, 3);
    // The next Usenet round takes the album over.
    answer(&r, vec![release("a", "Radiohead - OK Computer FLAC", 300)]);
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!((run.adopted, run.grabbed), (1, 1));
    assert!(
        r.music.wanted_list(&r.admin).unwrap().is_empty(),
        "slskd let go of it"
    );
    assert_eq!(state(&r, id), RequestState::Processing);
    assert_eq!(
        r.music.usenet_wanted(&r.admin).unwrap()[0].stage,
        "downloading"
    );
    // slskd does not search for it any more.
    r.music.slskd_run().await.unwrap();
    assert_eq!(r.slskd.0.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn the_connection_is_admin_only_sealed_and_checked() {
    let r = rig(false, None);
    let user = Actor {
        id: Id::from_bytes([9; 16]),
        admin: false,
    };
    assert!(r.music.usenet_get(&user).is_err());
    assert!(r.music.usenet_save(&user, input(&r)).is_err());
    assert!(r.music.usenet_wanted(&user).is_err());
    assert!(r.music.usenet_get(&r.admin).unwrap().is_none());
    // Bad input.
    for bad in [
        UsenetInput {
            sab_url: "http://192.168.1.5:8080/?apikey=x".into(),
            ..input(&r)
        },
        UsenetInput {
            prowlarr_url: "http://169.254.169.254/".into(),
            ..input(&r)
        },
        UsenetInput {
            complete_dir: "relative".into(),
            ..input(&r)
        },
        UsenetInput {
            complete_dir: "/does/not/exist/anywhere".into(),
            ..input(&r)
        },
        UsenetInput {
            sab_api_key: None,
            ..input(&r)
        },
        UsenetInput {
            formats: Some(vec!["ogg".into()]),
            ..input(&r)
        },
        UsenetInput {
            after_tries: Some(0),
            ..input(&r)
        },
        UsenetInput {
            category: Some("../x".into()),
            ..input(&r)
        },
    ] {
        assert!(r.music.usenet_save(&r.admin, bad).is_err());
    }
    let v = r.music.usenet_save(&r.admin, input(&r)).unwrap();
    assert!(
        !v.sab_api_key.contains(SKEY) && !v.prowlarr_api_key.contains(PKEY),
        "masked"
    );
    assert_eq!((v.category.as_str(), v.after_tries), ("music", 3));
    let raw = SettingRepo::get(&r.store, "music_requests.usenet")
        .unwrap()
        .unwrap()
        .to_string();
    assert!(
        !raw.contains(SKEY) && !raw.contains(PKEY),
        "the keys are sealed at rest: {raw}"
    );
    // A key left out stays for the same address, and not for another.
    let mut again = input(&r);
    again.prowlarr_api_key = None;
    again.sab_api_key = Some(String::new());
    r.music.usenet_save(&r.admin, again.clone()).unwrap();
    again.sab_url = "http://192.168.1.6:8080".into();
    assert!(r.music.usenet_save(&r.admin, again).is_err());
    // The test route asks both, and the folder.
    let p = r
        .music
        .usenet_probe(
            &r.admin,
            UsenetProbeInput {
                prowlarr_url: "http://192.168.1.5:9696".into(),
                prowlarr_api_key: None,
                sab_url: "http://192.168.1.5:8080/sabnzbd".into(),
                sab_api_key: None,
                complete_dir: Some(r.complete.to_string_lossy().into_owned()),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (p.prowlarr.version.as_str(), p.sabnzbd.version.as_str()),
        ("1.30", "4.2")
    );
    assert_eq!(p.complete_dir_ok, Some(true));
    r.music.usenet_delete(&r.admin).unwrap();
    assert!(r.music.usenet_get(&r.admin).unwrap().is_none());
}

/// The disk with the music is away: an import folder in the bare mount point would make the whole
/// library look deleted, and nobody would find the album there later.
#[tokio::test]
async fn an_album_waits_while_the_disk_of_the_library_is_away() {
    let r = rig(false, None);
    connect(&r);
    let id = request(&r);
    answer(
        &r,
        vec![release("flac", "Radiohead - OK Computer 1997 FLAC", 300)],
    );
    r.music.usenet_run().await.unwrap();
    r.sab.finish(
        "nzo1",
        Outcome::Completed,
        "/data/complete/music/Radiohead - OK Computer",
    );
    write_complete(&r, "Radiohead - OK Computer");
    r.ingest.1.store(true, Ordering::SeqCst);
    assert_eq!(r.music.usenet_run().await.unwrap().imported, 0);
    assert!(!r.root.join("Swiftly Import").exists());
    assert!(r.complete.join("music/Radiohead - OK Computer").exists());
    assert_eq!(state(&r, id), RequestState::Processing);
    let w = r.music.usenet_wanted(&r.admin).unwrap();
    assert_eq!(w[0].reason, "import_waits");
    // It is back.
    r.ingest.1.store(false, Ordering::SeqCst);
    r.clock.fetch_add(3_600_000, Ordering::SeqCst);
    assert_eq!(r.music.usenet_run().await.unwrap().imported, 1);
    assert_eq!(
        std::fs::read_dir(r.root.join("Swiftly Import"))
            .unwrap()
            .count(),
        1
    );
}

// ---- why nothing comes, as a code for the apps ----

fn code(r: &Rig, id: Id) -> Option<&'static str> {
    let q = r.music.get(&r.admin, id).unwrap();
    r.music.error_codes(&[q]).get(&id).copied()
}

#[tokio::test]
async fn an_empty_usenet_search_says_nobody_has_it_until_somebody_does() {
    let r = rig(false, None);
    connect(&r);
    let id = request(&r);
    r.prowlarr
        .0
        .lock()
        .unwrap()
        .answers
        .push_back(Err(ArrError::Network("connection refused".into())));
    r.music.usenet_run().await.unwrap();
    assert_eq!(code(&r, id), None, "Prowlarr did not answer");
    r.clock.fetch_add(DAY, Ordering::SeqCst);
    assert_eq!(r.music.usenet_run().await.unwrap().searched, 1);
    assert_eq!(code(&r, id), Some("nobody_has_it"));
    r.clock.fetch_add(DAY, Ordering::SeqCst);
    let only = || vec![release("a", "Radiohead - OK Computer FLAC", 300)];
    answer(&r, only());
    assert_eq!(r.music.usenet_run().await.unwrap().grabbed, 1);
    assert_eq!(code(&r, id), None, "it loads");
    // The only release there is turned out broken: that is not nobody.
    r.sab.finish("nzo1", Outcome::Failed("Aborted".into()), "");
    r.music.usenet_run().await.unwrap();
    assert_eq!(code(&r, id), None);
    r.clock.fetch_add(DAY, Ordering::SeqCst);
    answer(&r, only());
    let run = r.music.usenet_run().await.unwrap();
    assert_eq!((run.searched, run.grabbed), (1, 0));
    assert_eq!(code(&r, id), None);
}

#[tokio::test]
async fn with_two_services_both_have_to_look_before_nobody_has_it() {
    let r = rig(true, None);
    let slskd = SlskdInput {
        url: "http://192.168.1.5:5030".into(),
        api_key: Some("slskd-key-1234567890".into()),
        downloads_dir: r.complete.to_string_lossy().into_owned(),
        mode: None,
        formats: None,
        min_speed_kib: None,
        enabled: None,
    };
    r.music.slskd_save(&r.admin, slskd).unwrap();
    connect(&r);
    let id = request(&r);
    for _ in 0..3 {
        r.music.slskd_run().await.unwrap();
        assert_eq!(code(&r, id), None, "Usenet has not looked yet");
        r.clock.fetch_add(DAY, Ordering::SeqCst);
    }
    assert_eq!(r.slskd.0.load(Ordering::SeqCst), 3);
    assert_eq!(r.music.usenet_run().await.unwrap().searched, 1);
    assert_eq!(code(&r, id), Some("nobody_has_it"));
    r.clock.fetch_add(DAY, Ordering::SeqCst);
    answer(&r, vec![release("a", "Radiohead - OK Computer FLAC", 300)]);
    assert_eq!(r.music.usenet_run().await.unwrap().grabbed, 1);
    assert_eq!(code(&r, id), None);
}

#[tokio::test]
async fn a_usenet_album_without_musicbrainz_numbers_ends_its_request_also_from_quarantine() {
    for held_back in [false, true] {
        let r = rig(false, held_back.then_some(100_000));
        connect(&r);
        let id = if held_back {
            let (id, name) = quarantined(&r).await;
            r.music.usenet_quarantine_release(&r.admin, &name).unwrap();
            id
        } else {
            let id = request(&r);
            answer(&r, vec![release("a", "Radiohead - OK Computer FLAC", 300)]);
            r.music.usenet_run().await.unwrap();
            let storage = "/data/complete/music/Radiohead - OK Computer";
            r.sab.finish("nzo1", Outcome::Completed, storage);
            write_complete(&r, "Radiohead - OK Computer");
            assert_eq!(r.music.usenet_run().await.unwrap().imported, 1);
            id
        };
        assert_eq!(r.music.usenet_run().await.unwrap().finished, 0);
        assert_eq!(state(&r, id), RequestState::Processing);
        r.have.1.store(true, Ordering::SeqCst);
        assert_eq!(r.music.usenet_run().await.unwrap().finished, 1);
        assert_eq!(state(&r, id), RequestState::Available);
    }
}
