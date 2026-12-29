//! What goes wrong on the Usenet way: lost answers, a restart in the middle, services that are away,
//! wrong keys, requests deleted at a bad moment. The real clients talk to a made Prowlarr and a made
//! SABnzbd that behave like SABnzbd 4.5.1 (`queue delete` of a job that is not in the queue is
//! `status: false`; `del_files` really deletes) and that also hold entries of somebody else.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use engine_db::Store;
use engine_domain::music_requests::{MusicAvailabilityRepo, MusicRequestKind};
use engine_domain::requests::RequestState;
use engine_domain::{Id, LibraryKind, LibraryRepo, NewLibrary};
use engine_requests::arr::ArrError;
use engine_requests::crypto::Seal;
use engine_requests::prowlarr::{ProwlarrApi, ProwlarrClient, ProwlarrConnector};
use engine_requests::sabnzbd::{SabApi, SabClient, SabConnector};
use engine_requests::{
    Actor, ImportTrigger, MusicRequests, MusicRequestsConfig, NewMusicRequest, UsenetInput,
};
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport, TransportReason, Url};

use super::usenet::{Albums, Have, Ingest};

const PKEY: &str = "prowlarr-key-1234567890";
const SKEY: &str = "sab-secret-key-0123456789";
const SEC: i64 = 1_000;
const MIN: i64 = 60 * SEC;

// ---- the made services ----

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum At {
    Queue,
    /// Loaded, SABnzbd still checks it: in the history, without a folder of its name.
    Checking,
    Completed,
    Failed,
    /// Deleted by an API call (or by hand).
    Gone,
}

#[derive(Clone, Debug)]
struct Entry {
    id: String,
    name: String,
    link: String,
    at: At,
    /// What it loaded so far, or the finished folder.
    dir: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Way {
    #[default]
    Fine,
    /// Nothing gets through.
    Away,
    BadKey,
    /// The next order arrives, its answer does not.
    LoseAnswer,
    /// The next order does not arrive.
    LoseOrder,
    /// The next order arrives and the call never ends.
    Hang,
    /// Orders take a moment.
    Slow,
}

#[derive(Default)]
pub(super) struct World {
    entries: Vec<Entry>,
    pub(super) orders: usize,
    sab: Way,
    prowlarr: Way,
    /// Album words Prowlarr answers 500 for.
    broken: Vec<&'static str>,
    searches: Vec<String>,
    pub(super) complete: PathBuf,
    /// The next delete of a history entry never gets its answer.
    hang_delete: bool,
    /// What the queue says about its jobs instead of `Downloading`.
    status: Option<&'static str>,
    /// The whole queue is paused; the jobs in it do not say so.
    paused: bool,
    /// SABnzbd answers 500 whenever this job is to be stopped.
    pub(super) stubborn: &'static str,
}

#[derive(Clone, Default)]
pub(super) struct Net(Arc<Mutex<World>>);

fn away() -> ErrorKind {
    ErrorKind::Transport(TransportReason::Other("connection refused".into()))
}

impl Net {
    pub(super) fn w(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    fn prowlarr(&self, q: &HashMap<String, String>) -> Result<HttpResponse, ErrorKind> {
        let mut w = self.w();
        let text = q["query"].clone();
        w.searches.push(text.clone());
        match w.prowlarr {
            Way::Away => return Err(away()),
            Way::BadKey => {
                return Ok(HttpResponse::new(401, format!("bad key {PKEY}")));
            }
            _ => {}
        }
        if w.broken.iter().any(|b| text.contains(b)) {
            return Ok(HttpResponse::new(500, "Search failed"));
        }
        let hit = |n: u32| {
            format!(
                r#"{{"guid":"{text} {n}","title":"{text} FLAC {}","size":{},"indexer":"x","protocol":"usenet","downloadUrl":"http://p:9696/dl?apikey={PKEY}&n={n}"}}"#,
                "extra ".repeat(n as usize),
                300 * 1024 * 1024
            )
        };
        Ok(HttpResponse::new(200, format!("[{},{}]", hit(0), hit(1))))
    }

    /// The answer, and whether the call never ends.
    fn sab(&self, q: &HashMap<String, String>) -> (Result<HttpResponse, ErrorKind>, Way) {
        let mut w = self.w();
        if w.sab == Way::Away {
            return (Err(away()), Way::Fine);
        }
        if w.sab == Way::BadKey {
            let no = format!("API Key Incorrect: {}", q["apikey"]);
            return (Ok(HttpResponse::new(403, no)), Way::Fine);
        }
        let ok = |t: String| Ok(HttpResponse::new(200, t));
        let mode = q["mode"].as_str();
        let lists = |a: At| match mode {
            "queue" => a == At::Queue,
            _ => matches!(a, At::Checking | At::Completed | At::Failed),
        };
        if mode == "addurl" {
            let way = w.sab;
            if way != Way::Slow {
                w.sab = Way::Fine;
            }
            if way == Way::LoseOrder {
                return (Err(away()), Way::Fine);
            }
            w.orders += 1;
            let id = format!("SABnzbd_nzo_{}", w.orders);
            let (name, link) = (q["nzbname"].clone(), q["name"].clone());
            w.add(&id, &name, &link, At::Queue);
            let answer = ok(format!(r#"{{"status":true,"nzo_ids":["{id}"]}}"#));
            return match way {
                Way::LoseAnswer => (Err(away()), Way::Fine),
                w => (answer, w),
            };
        }
        if q.get("name").map(String::as_str) == Some("delete") {
            if q["value"] == w.stubborn {
                return (Ok(HttpResponse::new(500, "")), Way::Fine);
            }
            if mode == "history" && w.hang_delete {
                w.hang_delete = false;
                return (Err(away()), Way::Hang);
            }
            let files = q.get("del_files").map(String::as_str) == Some("1");
            let hit = w
                .entries
                .iter_mut()
                .find(|e| e.id == q["value"] && lists(e.at));
            let known = hit.is_some();
            if let Some(e) = hit {
                e.at = At::Gone;
                if files {
                    std::fs::remove_dir_all(&e.dir).unwrap();
                }
            }
            return (
                ok(match (mode, known) {
                    ("queue", false) => r#"{"status":false,"nzo_ids":[]}"#.into(),
                    _ => r#"{"status":true}"#.into(),
                }),
                Way::Fine,
            );
        }
        // The newest first, `limit` at most, as SABnzbd does for its history.
        let limit = q["limit"].parse().unwrap();
        let slots: Vec<String> = w
            .entries
            .iter()
            .rev()
            .filter(|e| lists(e.at) && q.get("search").is_none_or(|s| e.name.contains(s.as_str())))
            .take(limit)
            .map(|e| {
                let status = match e.at {
                    At::Queue => w.status.unwrap_or("Downloading"),
                    At::Checking => "Verifying",
                    At::Completed => "Completed",
                    _ => "Failed",
                };
                format!(
                    r#"{{"nzo_id":"{}","filename":"{n}","name":"{n}","status":"{status}","percentage":"7","storage":"{}","fail_message":"Aborted"}}"#,
                    e.id,
                    e.dir.display(),
                    n = e.name
                )
            })
            .collect();
        (
            ok(format!(
                r#"{{"{mode}":{{"paused":{},"slots":[{}]}}}}"#,
                w.paused,
                slots.join(",")
            )),
            Way::Fine,
        )
    }
}

impl World {
    fn add(&mut self, id: &str, name: &str, link: &str, at: At) {
        let dir = self.complete.join("music").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("01 Track.flac"), b"x").unwrap();
        self.entries.push(Entry {
            id: id.into(),
            name: name.into(),
            link: link.into(),
            at,
            dir,
        });
    }

    /// The downloads are done: each folder has the name of its job, as SABnzbd leaves it.
    pub(super) fn finish(&mut self) {
        for e in &mut self.entries {
            let to = e.dir.with_file_name(&e.name);
            std::fs::rename(&e.dir, &to).unwrap();
            (e.dir, e.at) = (to, At::Completed);
        }
    }

    fn entry(&mut self, id: &str) -> &mut Entry {
        self.entries.iter_mut().find(|e| e.id == id).unwrap()
    }

    pub(super) fn set(&mut self, id: &str, at: At) {
        self.entry(id).at = at;
    }

    pub(super) fn at(&mut self, id: &str) -> At {
        self.entry(id).at
    }
}

impl HttpTransport for Net {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        let q: HashMap<String, String> = req
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if req.url.path().ends_with("/search") {
            return self.prowlarr(&q);
        }
        let (answer, way) = self.sab(&q);
        match way {
            Way::Hang => std::future::pending().await,
            Way::Slow => tokio::time::sleep(Duration::from_millis(150)).await,
            _ => {}
        }
        answer
    }
}

impl SabConnector for Net {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn SabApi>, ArrError> {
        let base = Url::parse(url).unwrap();
        Ok(Box::new(SabClient::new(self.clone(), base, key)))
    }
}

impl ProwlarrConnector for Net {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn ProwlarrApi>, ArrError> {
        let base = Url::parse(url).unwrap();
        Ok(Box::new(ProwlarrClient::new(self.clone(), base, key)))
    }
}

// ---- the rig ----

struct Rig {
    store: Store,
    music: MusicRequests,
    net: Net,
    have: Arc<Have>,
    clock: Arc<AtomicI64>,
    admin: Actor,
    root: PathBuf,
    work: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
        if let Some(d) = self.net.w().complete.parent() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

fn engine(store: &Store, net: &Net, have: &Arc<Have>, clock: &Arc<AtomicI64>) -> MusicRequests {
    engine_with(store, net, have, clock, Arc::new(Ingest::default()))
}

fn engine_with(
    store: &Store,
    net: &Net,
    have: &Arc<Have>,
    clock: &Arc<AtomicI64>,
    ingest: Arc<dyn ImportTrigger>,
) -> MusicRequests {
    let clock = Arc::clone(clock);
    MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(move || clock.load(Ordering::SeqCst)),
    })
    .with_usenet(
        Arc::new(net.clone()),
        Arc::new(net.clone()),
        Seal::new(b"test-master-key"),
        Arc::clone(have) as Arc<dyn MusicAvailabilityRepo>,
        Arc::new(Albums),
        ingest,
    )
}

fn input(complete: &std::path::Path) -> UsenetInput {
    UsenetInput {
        prowlarr_url: "http://192.168.1.5:9696".into(),
        prowlarr_api_key: Some(PKEY.into()),
        sab_url: "http://192.168.1.5:8080".into(),
        sab_api_key: Some(SKEY.into()),
        complete_dir: complete.to_string_lossy().into_owned(),
        category: None,
        formats: None,
        after_tries: None,
        enabled: None,
    }
}

fn rig() -> Rig {
    rig_at(&std::env::temp_dir())
}

/// `complete` is SABnzbd's side, maybe on another file system.
fn rig_at(complete: &std::path::Path) -> Rig {
    static N: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        "swiftly-usenet-faults-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    );
    let work = std::env::temp_dir().join(&name);
    let (root, complete) = (work.join("music"), complete.join(name).join("complete"));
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
    let net = Net::default();
    net.w().complete.clone_from(&complete);
    let have = Arc::new(Have(AtomicBool::new(false), AtomicBool::new(false)));
    let clock = Arc::new(AtomicI64::new(1_764_633_600_000));
    let music = engine(&store, &net, &have, &clock);
    let admin = Actor {
        id: Id::from_bytes([1; 16]),
        admin: true,
    };
    music.usenet_save(&admin, input(&complete)).unwrap();
    Rig {
        store,
        music,
        net,
        have,
        clock,
        admin,
        root,
        work,
    }
}

impl Rig {
    fn ask(&self, n: u32, title: &str) -> Id {
        self.music
            .create(
                &self.admin,
                NewMusicRequest {
                    kind: MusicRequestKind::Album,
                    mbid: format!("9c9f1380-2516-4fc9-a3e6-{n:012}"),
                    title: title.into(),
                    artist: Some("Radiohead".into()),
                },
            )
            .unwrap()
            .id
    }

    /// One round, half a minute after the last one.
    async fn round(&self) {
        self.clock.fetch_add(30 * SEC, Ordering::SeqCst);
        self.music.usenet_run().await.unwrap();
    }

    async fn rounds(&self, n: usize) {
        for _ in 0..n {
            self.round().await;
        }
    }

    fn restart(&mut self) {
        self.music = engine(&self.store, &self.net, &self.have, &self.clock);
    }

    /// Stage and reason of the request's job.
    fn job(&self, id: Id) -> (String, String) {
        self.music
            .usenet_wanted(&self.admin)
            .unwrap()
            .into_iter()
            .find(|w| w.request_id == id.to_string())
            .map_or_else(Default::default, |w| (w.stage.into(), w.reason))
    }

    fn note(&self, id: Id) -> String {
        let r = self.music.get(&self.admin, id).unwrap();
        r.error.unwrap_or_default()
    }

    async fn delete(&self, id: Id) {
        self.music.delete_and_stop(&self.admin, id).await.unwrap();
    }

    /// The connection as the settings page reads it.
    fn settings(&self) -> serde_json::Value {
        serde_json::to_value(self.music.usenet_get(&self.admin).unwrap()).unwrap()
    }
}

// ---- a download that stands still (U12) ----

#[tokio::test]
async fn only_a_running_download_that_stands_still_for_hours_is_given_up() {
    const HOUR: usize = 120;
    let mut r = rig();
    let id = r.ask(1, "OK Computer");
    r.rounds(2).await;
    let loads = ("downloading".to_owned(), "downloading".to_owned());
    r.net.w().paused = true;
    r.rounds(7 * HOUR).await;
    assert_eq!(r.job(id), loads, "the queue is paused");
    r.net.w().paused = false;
    r.net.w().status = Some("Queued");
    r.rounds(7 * HOUR).await;
    assert_eq!(r.job(id), loads, "others are loaded first");
    r.net.w().status = None;
    r.rounds(4 * HOUR).await;
    r.clock.fetch_add(8 * 60 * MIN, Ordering::SeqCst);
    r.restart();
    r.rounds(HOUR).await;
    assert_eq!(r.job(id), loads, "the engine was off");
    r.rounds(HOUR + 10).await;
    assert_eq!(r.job(id), ("wanted".into(), "stalled".into()));
    assert_eq!(r.net.w().at("SABnzbd_nzo_1"), At::Gone);
}

// ---- an order whose answer gets lost (U10) ----

#[tokio::test]
async fn an_order_whose_answer_got_lost_is_found_again_and_not_made_twice() {
    let r = rig();
    r.net.w().sab = Way::LoseAnswer;
    let id = r.ask(1, "OK Computer");
    r.rounds(6).await;
    assert_eq!(r.net.w().orders, 1, "one order");
    assert_eq!(r.job(id).0, "downloading");
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    r.round().await;
    assert_eq!(r.job(id).0, "imported");
}

#[tokio::test]
async fn an_engine_that_stops_in_the_middle_of_an_order_finds_it_after_the_restart() {
    let mut r = rig();
    r.net.w().sab = Way::Hang;
    let id = r.ask(1, "OK Computer");
    // The engine is gone before SABnzbd's answer is there.
    let cut = tokio::time::timeout(Duration::from_millis(200), r.music.usenet_run()).await;
    assert!(cut.is_err());
    assert_eq!(r.net.w().orders, 1);
    r.restart();
    r.rounds(6).await;
    assert_eq!(r.net.w().orders, 1, "one order");
    assert_eq!(r.job(id).0, "downloading");
}

#[tokio::test]
async fn an_order_that_never_arrived_is_made_again_once() {
    let r = rig();
    r.net.w().sab = Way::LoseOrder;
    let id = r.ask(1, "OK Computer");
    r.rounds(8).await;
    assert_eq!(r.job(id), ("wanted".into(), "order_lost".into()));
    r.clock.fetch_add(40 * MIN, Ordering::SeqCst);
    r.rounds(3).await;
    assert_eq!(r.net.w().orders, 1);
    assert_eq!(r.job(id).0, "downloading");
}

#[tokio::test]
async fn an_order_that_can_not_be_told_apart_is_left_alone_and_the_admin_is_told() {
    let r = rig();
    r.net.w().sab = Way::LoseAnswer;
    let id = r.ask(1, "OK Computer");
    r.round().await;
    let name = r.net.w().entry("SABnzbd_nzo_1").name.clone();
    r.net.w().add("copy", &name, "", At::Queue);
    r.rounds(6).await;
    assert_eq!(r.net.w().orders, 1);
    assert!(r.note(id).contains("several entries"), "{}", r.note(id));
    r.delete(id).await;
    r.rounds(3).await;
    for e in ["SABnzbd_nzo_1", "copy"] {
        assert_eq!(r.net.w().at(e), At::Queue, "{e} is not touched");
    }
}

#[tokio::test]
async fn a_job_beyond_the_end_of_sabnzbds_lists_is_not_ordered_again() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    for n in 0..220 {
        r.net
            .w()
            .add(&format!("other{n}"), "Something", "", At::Completed);
    }
    r.clock.fetch_add(60 * MIN, Ordering::SeqCst);
    r.round().await;
    assert_eq!(r.job(id).0, "imported");
    assert_eq!(r.net.w().orders, 1);
}

#[tokio::test]
async fn run_now_during_a_round_orders_only_once() {
    let r = rig();
    r.net.w().sab = Way::Slow;
    r.ask(1, "OK Computer");
    let (a, b) = tokio::join!(r.music.usenet_run(), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        r.music.usenet_run_now(&r.admin).await
    });
    assert_eq!((a.unwrap().grabbed, b.unwrap().grabbed), (1, 0));
    assert_eq!(r.net.w().orders, 1);
}

// ---- deleting a request ----

#[tokio::test]
async fn a_request_deleted_while_prowlarr_has_trouble_stops_its_download() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    assert_eq!(r.job(id).0, "downloading");
    r.net.w().prowlarr = Way::Away;
    r.ask(2, "Amnesiac");
    r.round().await;
    r.delete(id).await;
    // Within the pause after Prowlarr's failure.
    r.clock.fetch_add(10 * SEC, Ordering::SeqCst);
    r.music.usenet_run().await.unwrap();
    r.rounds(3).await;
    assert_eq!(r.net.w().at("SABnzbd_nzo_1"), At::Gone);
    let dir = r.net.w().entry("SABnzbd_nzo_1").dir.clone();
    assert!(!dir.exists(), "what it loaded so far is gone too");
}

#[tokio::test]
async fn a_request_deleted_while_sabnzbd_is_away_stops_its_download_later() {
    let mut r = rig();
    let (a, b) = (r.ask(1, "OK Computer"), r.ask(2, "Amnesiac"));
    r.rounds(2).await;
    assert_eq!(r.net.w().orders, 2);
    r.net.w().sab = Way::Away;
    r.delete(a).await;
    r.music.usenet_wanted_cancel(&r.admin, b).await.unwrap();
    r.rounds(3).await;
    r.restart();
    r.net.w().sab = Way::Fine;
    r.rounds(3).await;
    for e in ["SABnzbd_nzo_1", "SABnzbd_nzo_2"] {
        assert_eq!(r.net.w().at(e), At::Gone, "{e}");
    }
}

#[tokio::test]
async fn a_request_deleted_before_its_lost_answer_was_found_stops_the_download() {
    let r = rig();
    r.net.w().sab = Way::LoseAnswer;
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.delete(id).await;
    r.rounds(4).await;
    assert_eq!(r.net.w().orders, 1);
    assert_eq!(r.net.w().at("SABnzbd_nzo_1"), At::Gone);
}

#[tokio::test]
async fn a_finished_download_that_is_not_taken_over_yet_stays_when_the_request_is_deleted() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    r.delete(id).await;
    r.rounds(3).await;
    let e = r.net.w().entry("SABnzbd_nzo_1").clone();
    assert!(e.dir.join("01 Track.flac").exists());
    assert_eq!(e.at, At::Completed);
}

#[tokio::test]
async fn what_is_in_the_music_folder_stays_when_the_request_is_deleted() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    r.round().await;
    let file = r
        .root
        .join("Swiftly Import/Radiohead - OK Computer/01 Track.flac");
    assert!(file.exists());
    r.delete(id).await;
    r.rounds(3).await;
    assert!(file.exists());
}

#[tokio::test]
async fn entries_of_somebody_else_are_never_touched() {
    let r = rig();
    // The same album, ordered by hand: one loads, one is finished, one failed.
    let foreign = [
        ("own1", At::Queue),
        ("own2", At::Completed),
        ("own3", At::Failed),
    ];
    for (e, at) in foreign {
        r.net.w().add(e, "Radiohead - OK Computer", "", at);
    }
    let untouched = |when: &str| {
        for (e, at) in foreign {
            let x = r.net.w().entry(e).clone();
            assert_eq!(x.at, at, "{e} {when}");
            assert!(x.dir.join("01 Track.flac").exists(), "{e} {when}");
        }
    };
    // An order that never arrived is not mixed up with them.
    r.net.w().sab = Way::LoseOrder;
    let id = r.ask(1, "OK Computer");
    r.rounds(4).await;
    r.delete(id).await;
    r.rounds(3).await;
    untouched("after a lost order");
    // Failed, then loaded and taken over, then deleted.
    let id = r.ask(2, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Failed);
    r.round().await;
    untouched("after a failure");
    r.clock.fetch_add(40 * MIN, Ordering::SeqCst);
    r.round().await;
    r.net.w().set("SABnzbd_nzo_2", At::Completed);
    r.round().await;
    assert_eq!(r.job(id).0, "imported");
    r.delete(id).await;
    r.rounds(2).await;
    untouched("after an import");
    // Cancelled while it loads.
    let id = r.ask(3, "OK Computer");
    r.round().await;
    r.music.usenet_wanted_cancel(&r.admin, id).await.unwrap();
    assert_eq!(r.net.w().at("SABnzbd_nzo_3"), At::Gone);
    untouched("after a cancel");
}

#[tokio::test]
async fn one_download_sabnzbd_can_not_stop_does_not_hold_up_the_others() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().stubborn = "SABnzbd_nzo_1";
    r.delete(id).await;
    let other = r.ask(2, "Amnesiac");
    r.rounds(3).await;
    assert_eq!(r.job(other).0, "downloading");
    // Tried again, and it works after all.
    r.net.w().stubborn = "";
    r.round().await;
    assert_eq!(r.net.w().at("SABnzbd_nzo_1"), At::Gone);
    // The next one does not work for days: while SABnzbd lists it, it is tried again.
    r.net.w().stubborn = "SABnzbd_nzo_2";
    r.delete(other).await;
    r.round().await;
    r.clock.fetch_add(25 * 60 * MIN, Ordering::SeqCst);
    r.rounds(2).await;
    r.net.w().stubborn = "";
    r.rounds(2).await;
    assert_eq!(r.net.w().at("SABnzbd_nzo_2"), At::Gone);
}

#[tokio::test]
async fn while_sabnzbd_still_loads_the_album_nothing_new_is_ordered_however_long_it_takes() {
    let mut r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().stubborn = "SABnzbd_nzo_1";
    r.rounds(6 * 120 + 10).await;
    assert_eq!(r.job(id), ("wanted".into(), "stalled".into()));
    // Longer than the release is kept away.
    for _ in 0..3 {
        r.clock.fetch_add(3 * 24 * 60 * MIN, Ordering::SeqCst);
        r.rounds(2).await;
        r.restart();
    }
    assert_eq!(r.net.w().orders, 1);
    assert_eq!(r.job(id), ("wanted".into(), "still_loading".into()));
    assert!(r.note(id).contains("SABnzbd has not ended"));
    // It refuses as before, but it no longer lists the download.
    r.net.w().set("SABnzbd_nzo_1", At::Gone);
    r.rounds(2).await;
    assert_eq!(r.net.w().orders, 2);
}

#[tokio::test]
async fn an_album_asked_for_again_waits_for_the_end_of_its_old_usenet_download() {
    let mut r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().stubborn = "SABnzbd_nzo_1";
    r.delete(id).await;
    r.ask(1, "OK Computer");
    r.rounds(3).await;
    r.restart();
    r.rounds(3).await;
    assert_eq!(r.net.w().orders, 1);
    r.net.w().stubborn = "";
    r.rounds(2).await;
    assert_eq!(r.net.w().orders, 2);
    assert_eq!(r.net.w().at("SABnzbd_nzo_1"), At::Gone);
}

#[tokio::test]
async fn a_new_connection_ends_the_old_orders_by_their_saved_id_or_mark_and_nobody_elses() {
    let r = rig();
    let known = r.ask(1, "OK Computer");
    r.round().await;
    let lost = r.ask(2, "Amnesiac");
    r.net.w().sab = Way::LoseAnswer;
    r.round().await;
    assert_eq!(r.net.w().orders, 2);
    r.net.w().sab = Way::Away;
    r.delete(known).await;
    r.delete(lost).await;
    r.music.usenet_delete(&r.admin).unwrap();
    // Meanwhile somebody loads the same albums by hand.
    for (id, name) in [("own1", "OK Computer"), ("own2", "Amnesiac")] {
        let name = format!("Radiohead - {name}");
        r.net.w().add(id, &name, "", At::Queue);
    }
    r.net.w().sab = Way::Fine;
    let complete = r.net.w().complete.clone();
    r.music.usenet_save(&r.admin, input(&complete)).unwrap();
    r.ask(2, "Amnesiac");
    r.rounds(3).await;
    for (id, at) in [
        ("SABnzbd_nzo_1", At::Gone),
        ("SABnzbd_nzo_2", At::Gone),
        ("own1", At::Queue),
        ("own2", At::Queue),
    ] {
        assert_eq!(r.net.w().at(id), at, "{id}");
    }
    assert_eq!(r.net.w().orders, 3, "the new wish does not wait for them");
}

// ---- the way into the library ----

/// The albums in the import folder, hidden ones too, with how many files each holds.
fn albums(r: &Rig) -> Vec<(String, usize)> {
    let files = |d: &std::path::Path| std::fs::read_dir(d).map_or(0, Iterator::count);
    let mut v: Vec<_> = std::fs::read_dir(r.root.join("Swiftly Import"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name, files(&e.path()))
        })
        .collect();
    v.sort();
    v
}

fn whole() -> Vec<(String, usize)> {
    vec![("Radiohead - OK Computer".into(), 1)]
}

#[tokio::test]
async fn a_stop_before_sabnzbds_entry_is_cleared_loads_nothing_again() {
    let mut r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    r.net.w().hang_delete = true;
    let cut = tokio::time::timeout(Duration::from_millis(500), r.music.usenet_run()).await;
    assert!(cut.is_err());
    assert_eq!(albums(&r), whole());
    r.restart();
    r.round().await;
    assert_eq!(r.job(id).0, "imported");
    r.clock.fetch_add(60 * MIN, Ordering::SeqCst);
    r.rounds(3).await;
    assert_eq!(albums(&r), whole());
    assert_eq!(r.net.w().orders, 1);
    assert_eq!(r.net.w().at("SABnzbd_nzo_1"), At::Gone);
}

/// The engine stops at the moment the scan is asked for.
struct Crash;
impl ImportTrigger for Crash {
    fn scan(&self, _: PathBuf) {
        panic!("the power is gone");
    }
}

#[tokio::test]
async fn a_stop_before_the_import_is_saved_loads_nothing_again_and_scans() {
    let mut r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    let dying = engine_with(&r.store, &r.net, &r.have, &r.clock, Arc::new(Crash));
    assert!(
        tokio::spawn(async move { dying.usenet_run().await })
            .await
            .is_err()
    );
    let ingest = Arc::new(Ingest::default());
    r.music = engine_with(
        &r.store,
        &r.net,
        &r.have,
        &r.clock,
        Arc::clone(&ingest) as Arc<dyn ImportTrigger>,
    );
    r.clock.fetch_add(60 * MIN, Ordering::SeqCst);
    r.rounds(3).await;
    assert_eq!(r.job(id).0, "imported");
    assert_eq!(ingest.0.lock().unwrap().len(), 1);
    assert_eq!(albums(&r), whole());
    assert_eq!(r.net.w().orders, 1);
}

fn mode(p: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn an_import_the_disk_refuses_waits_with_a_note_and_goes_on_later() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    mode(&r.root, 0o555);
    r.round().await;
    assert!(r.note(id).contains("denied"), "{}", r.note(id));
    // The others go on meanwhile.
    let other = r.ask(2, "Amnesiac");
    r.rounds(6).await;
    assert_eq!(r.job(other).0, "downloading");
    assert_eq!(r.job(id).1, "import_waits");
    mode(&r.root, 0o755);
    r.clock.fetch_add(60 * MIN, Ordering::SeqCst);
    r.round().await;
    assert_eq!(r.job(id).0, "imported");
    assert_eq!(albums(&r), whole());
    assert_eq!(r.net.w().orders, 2, "one per album");
}

#[tokio::test]
async fn a_download_that_vanishes_before_it_is_taken_over_is_a_failure_like_any_other() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    mode(&r.root, 0o555);
    r.round().await;
    mode(&r.root, 0o755);
    let dir = r.net.w().entry("SABnzbd_nzo_1").dir.clone();
    std::fs::remove_dir_all(dir).unwrap();
    r.clock.fetch_add(60 * MIN, Ordering::SeqCst);
    r.round().await;
    assert_eq!(r.job(id), ("wanted".into(), "import_failed".into()));
    assert!(albums(&r).is_empty());
    r.clock.fetch_add(60 * MIN, Ordering::SeqCst);
    r.round().await;
    let mut w = r.net.w();
    let first = w.entry("SABnzbd_nzo_1").link.clone();
    assert_ne!(w.entry("SABnzbd_nzo_2").link, first, "the next source");
}

/// Across file systems every byte is copied; nobody may see the album before it is whole.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_album_is_never_seen_half_in_the_library() {
    use std::os::unix::fs::MetadataExt;
    let shm = std::path::Path::new("/dev/shm");
    let dev = |p: &std::path::Path| std::fs::metadata(p).unwrap().dev();
    assert_ne!(dev(shm), dev(&std::env::temp_dir()), "two file systems");
    let r = rig_at(shm);
    r.ask(1, "OK Computer");
    r.round().await;
    let dir = r.net.w().entry("SABnzbd_nzo_1").dir.clone();
    for n in 1..=8 {
        std::fs::write(dir.join(format!("{n:02} Track.flac")), vec![7u8; 8 << 20]).unwrap();
    }
    r.net.w().set("SABnzbd_nzo_1", At::Completed);
    let over = Arc::new(AtomicBool::new(false));
    let (import, stop) = (r.root.join("Swiftly Import"), Arc::clone(&over));
    let eye = std::thread::spawn(move || {
        let mut half = Vec::new();
        while !stop.load(Ordering::SeqCst) {
            let seen: u64 = std::fs::read_dir(import.join("Radiohead - OK Computer"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum();
            if seen != 0 && seen != 8 * (8 << 20) {
                half.push(seen);
            }
        }
        half
    });
    r.round().await;
    over.store(true, Ordering::SeqCst);
    assert!(eye.join().unwrap().is_empty(), "seen half");
    assert_eq!(albums(&r), vec![("Radiohead - OK Computer".into(), 8)]);
    assert!(!dir.exists());
}

// ---- SABnzbd's history (U1, U4) ----

#[tokio::test]
async fn the_own_entry_leaves_sabnzbds_history_and_no_files_with_it() {
    let r = rig();
    let id = r.ask(1, "OK Computer");
    r.round().await;
    r.net.w().set("SABnzbd_nzo_1", At::Failed);
    r.round().await;
    assert_eq!(r.job(id), ("wanted".into(), "download_failed".into()));
    let failed = r.net.w().entry("SABnzbd_nzo_1").clone();
    assert_eq!(failed.at, At::Gone);
    assert!(failed.dir.exists(), "history entries go without files");
    // The next source, and that one arrives.
    r.clock.fetch_add(40 * MIN, Ordering::SeqCst);
    r.round().await;
    let (a, b) = (failed.link, r.net.w().entry("SABnzbd_nzo_2").link.clone());
    assert_ne!(a, b);
    r.net.w().set("SABnzbd_nzo_2", At::Completed);
    r.round().await;
    assert_eq!(r.job(id).0, "imported");
    assert_eq!(r.net.w().at("SABnzbd_nzo_2"), At::Gone);
    r.have.0.store(true, Ordering::SeqCst);
    r.round().await;
    let state = r.music.get(&r.admin, id).unwrap().state;
    assert_eq!(state, RequestState::Available);
}

// ---- one bad title (U14) ----

#[tokio::test]
async fn a_title_prowlarr_fails_at_does_not_hold_up_the_others() {
    let r = rig();
    r.net.w().broken.push("amnesiac");
    let bad = r.ask(1, "Amnesiac");
    r.round().await;
    let good = r.ask(2, "OK Computer");
    r.rounds(4).await;
    assert_eq!(r.job(good).0, "downloading");
    assert_eq!(r.job(bad), ("wanted".into(), "prowlarr_error".into()));
    // It is tried again.
    r.net.w().broken.clear();
    r.rounds(12).await;
    assert_eq!(r.job(bad).0, "downloading");
}

// ---- the state of the services in the settings (U8, U9) ----

/// Everything logged on this thread while it lives.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn the_settings_say_which_service_has_trouble_and_no_key_is_shown_anywhere() {
    let log = Log::default();
    let out = log.clone();
    let _on = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || out.clone())
            .finish(),
    );
    let r = rig();
    let id = r.ask(1, "OK Computer");
    let mut shown = String::new();
    for (prowlarr, sab, want) in [
        (Way::Fine, Way::Away, ("null", "\"unreachable\"")),
        (Way::Fine, Way::BadKey, ("null", "\"bad_key\"")),
        (Way::Away, Way::Fine, ("\"unreachable\"", "null")),
        (Way::BadKey, Way::Fine, ("\"bad_key\"", "null")),
    ] {
        (r.net.w().prowlarr, r.net.w().sab) = (prowlarr, sab);
        // Longer than the pause after a failure.
        r.clock.fetch_add(20 * MIN, Ordering::SeqCst);
        r.round().await;
        let v = r.settings();
        assert_eq!(
            (
                v["prowlarrProblem"].to_string().as_str(),
                v["sabProblem"].to_string().as_str()
            ),
            want
        );
        let who = if sab == Way::Fine {
            "Prowlarr"
        } else {
            "SABnzbd"
        };
        assert!(r.note(id).starts_with(who), "{}", r.note(id));
        assert_eq!(r.net.w().orders, 0);
        shown += &format!("{v} {} {:?}", r.note(id), r.job(id));
    }
    (r.net.w().prowlarr, r.net.w().sab) = (Way::Fine, Way::Fine);
    r.clock.fetch_add(20 * MIN, Ordering::SeqCst);
    r.round().await;
    let v = r.settings();
    assert!(v["prowlarrProblem"].is_null() && v["sabProblem"].is_null());
    assert_eq!(r.job(id).0, "downloading");
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("bad_key"), "the log says it too: {log}");
    for text in [&shown, &log] {
        assert!(!text.contains(PKEY) && !text.contains(SKEY), "{text}");
    }
}

/// Nobody can say which of the two entries is ours, so none is stopped. While one of them loads, the
/// album is not ordered a second time.
#[tokio::test]
async fn an_album_whose_old_order_sabnzbd_lists_twice_waits_until_both_have_ended() {
    let r = rig();
    r.net.w().sab = Way::LoseAnswer;
    let id = r.ask(1, "OK Computer");
    r.round().await;
    let name = r.net.w().entry("SABnzbd_nzo_1").name.clone();
    r.net.w().add("copy", &name, "", At::Queue);
    r.delete(id).await;
    r.ask(1, "OK Computer");
    r.rounds(6).await;
    assert_eq!(r.net.w().orders, 1);
    // One of them is gone. The one that is left may be somebody else's: it goes on.
    r.net.w().set("SABnzbd_nzo_1", At::Gone);
    r.rounds(6).await;
    assert_eq!(r.net.w().orders, 1);
    assert_eq!(r.net.w().at("copy"), At::Queue);
    r.net.w().set("copy", At::Checking);
    r.rounds(3).await;
    assert_eq!(r.net.w().orders, 1);
    r.net.w().set("copy", At::Completed);
    r.rounds(3).await;
    assert_eq!(r.net.w().orders, 2, "both have ended");
}
