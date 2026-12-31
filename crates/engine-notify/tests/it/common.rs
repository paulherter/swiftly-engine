//! A local HTTP server that records what it gets and answers from a script, plus a fake lookup.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::requests::RequestState;
use engine_domain::{Event, Id, ItemKind, NotifyRepo};
use engine_notify::memory::MemoryRepo;
use engine_notify::{
    ItemBrief, Lookup, Notify, NotifyConfig, RequestBrief, Schedule, ServerFacts, TargetInput,
};
use engine_requests::crypto::Seal;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, broadcast, watch};

#[derive(Debug, Clone)]
pub struct Req {
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    pub fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }
}

type Script = Arc<Mutex<VecDeque<(u16, Vec<(String, String)>)>>>;

/// Keeps the answer to one request back until the test says so.
struct Hold {
    on: AtomicBool,
    arrived: Semaphore,
    go: Semaphore,
}

pub struct Server {
    pub addr: SocketAddr,
    reqs: Arc<Mutex<Vec<Req>>>,
    script: Script,
    count: watch::Receiver<usize>,
    hold: Arc<Hold>,
}

impl Server {
    pub async fn start() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let reqs: Arc<Mutex<Vec<Req>>> = Arc::default();
        let script: Script = Arc::default();
        let (tx, rx) = watch::channel(0usize);
        let (r2, s2) = (Arc::clone(&reqs), Arc::clone(&script));
        let hold = Arc::new(Hold {
            on: AtomicBool::new(false),
            arrived: Semaphore::new(0),
            go: Semaphore::new(0),
        });
        let h2 = Arc::clone(&hold);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else {
                    break;
                };
                let (r3, s3, tx) = (Arc::clone(&r2), Arc::clone(&s2), tx.clone());
                let h3 = Arc::clone(&h2);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let head_end = loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break p + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut lines = head.lines();
                    let path = lines
                        .next()
                        .unwrap_or("")
                        .split(' ')
                        .nth(1)
                        .unwrap_or("")
                        .to_owned();
                    let headers: Vec<(String, String)> = lines
                        .filter_map(|l| l.split_once(':'))
                        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                        .collect();
                    let len: usize = headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, v)| v.parse().ok())
                        .unwrap_or(0);
                    while buf.len() < head_end + len {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body = buf[head_end..].to_vec();
                    if h3.on.swap(false, Ordering::SeqCst) {
                        h3.arrived.add_permits(1);
                        h3.go.acquire().await.unwrap().forget();
                    }
                    let (status, extra) = s3.lock().unwrap().pop_front().unwrap_or((200, vec![]));
                    let mut out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n"
                    );
                    for (k, v) in extra {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    let _ = sock.write_all(out.as_bytes()).await;
                    let n = {
                        let mut g = r3.lock().unwrap();
                        g.push(Req {
                            path,
                            headers,
                            body,
                        });
                        g.len()
                    };
                    tx.send_replace(n);
                });
            }
        });
        Server {
            addr,
            reqs,
            script,
            count: rx,
            hold,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// The next request waits for its answer: [`Self::held`] says when it is there, [`Self::go_on`]
    /// answers it.
    pub fn hold_next(&self) {
        self.hold.on.store(true, Ordering::SeqCst);
    }

    pub async fn held(&self) {
        let there = self.hold.arrived.acquire();
        let there = tokio::time::timeout(Duration::from_secs(5), there).await;
        there.expect("no request came").unwrap().forget();
    }

    pub fn go_on(&self) {
        self.hold.go.add_permits(1);
    }

    /// The next answers, in order; after them every request gets 200.
    pub fn answer(&self, statuses: &[u16]) {
        self.script
            .lock()
            .unwrap()
            .extend(statuses.iter().map(|s| (*s, vec![])));
    }

    pub fn answer_with(&self, status: u16, headers: &[(&str, &str)]) {
        self.script.lock().unwrap().push_back((
            status,
            headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        ));
    }

    pub fn seen(&self) -> Vec<Req> {
        self.reqs.lock().unwrap().clone()
    }

    /// Waits until at least `n` requests arrived (5 s at most).
    pub async fn wait(&self, n: usize) -> Vec<Req> {
        let mut rx = self.count.clone();
        tokio::time::timeout(Duration::from_secs(5), async {
            while *rx.borrow_and_update() < n {
                rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {n} requests, got {}", self.seen().len()));
        self.seen()
    }
}

#[derive(Default)]
pub struct FakeLookup {
    pub items: Mutex<HashMap<Id, ItemBrief>>,
    pub requests: Mutex<HashMap<Id, RequestBrief>>,
    /// Requests the watchlist made (these also answer `request_extra`).
    pub watchlist: Mutex<std::collections::HashSet<Id>>,
    pub providers: Mutex<HashMap<Id, Vec<(&'static str, String)>>>,
}

impl FakeLookup {
    pub fn add(&self, kind: ItemKind, title: &str, parent: Option<Id>) -> Id {
        let id = Id::from_bytes(rand_bytes());
        self.items.lock().unwrap().insert(
            id,
            ItemBrief {
                kind,
                title: title.into(),
                year: Some(2024),
                parent,
            },
        );
        id
    }
}

fn rand_bytes() -> [u8; 16] {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    let mut b = [0u8; 16];
    b[8..].copy_from_slice(&N.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    b
}

impl Lookup for FakeLookup {
    fn item(&self, id: Id) -> Option<ItemBrief> {
        self.items.lock().unwrap().get(&id).cloned()
    }
    fn provider_ids(&self, id: Id) -> Vec<(&'static str, String)> {
        self.providers
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .unwrap_or_default()
    }
    fn request(&self, id: Id) -> Option<RequestBrief> {
        self.requests.lock().unwrap().get(&id).cloned()
    }
    fn request_extra(&self, id: Id) -> Option<engine_notify::RequestExtra> {
        self.watchlist
            .lock()
            .unwrap()
            .contains(&id)
            .then(|| engine_notify::RequestExtra {
                owner: Id::from_bytes([1; 16]),
                approved_by: None,
                error: None,
                from_watchlist: true,
                not_out: None,
            })
    }
}

pub struct Rig {
    pub notify: Notify,
    pub repo: Arc<MemoryRepo>,
    pub lookup: Arc<FakeLookup>,
    pub hub: broadcast::Sender<Event>,
}

pub fn schedule() -> Schedule {
    Schedule {
        backoff: vec![Duration::from_millis(10); 3],
        quiet: Duration::from_millis(150),
        max_pending: 200,
        max_pending_per_target: 50,
        signin_window: Duration::from_millis(150),
        concurrency: 4,
    }
}

pub fn rig_with(schedule: Schedule, now: i64) -> Rig {
    let repo = Arc::new(MemoryRepo::default());
    let lookup = Arc::new(FakeLookup::default());
    let notify = Notify::new(NotifyConfig {
        repo: Arc::clone(&repo) as Arc<dyn NotifyRepo>,
        seal: Seal::new(b"test-master-key"),
        lookup: Arc::clone(&lookup) as Arc<dyn Lookup>,
        clock: Arc::new(move || now),
        server: ServerFacts {
            name: "Swiftly".into(),
            version: "1.2.3".into(),
        },
        schedule,
    });
    let (hub, rx) = broadcast::channel(256);
    notify.spawn(rx).unwrap();
    Rig {
        notify,
        repo,
        lookup,
        hub,
    }
}

pub fn rig() -> Rig {
    rig_with(schedule(), 1_764_000_000_000)
}

pub fn input(kind: &str, url: String, events: &[&str]) -> TargetInput {
    TargetInput {
        name: format!("my {kind}"),
        kind: kind.into(),
        url,
        events: events.iter().map(|e| (*e).to_owned()).collect(),
        enabled: true,
        language: None,
        poster_base: None,
    }
}

/// Waits (5 s at most) until `f` is true; for state the worker writes after the last request.
pub async fn eventually(mut f: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f() {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition not reached");
}

pub fn activity(kind: &str, text: &str, overview: Option<&str>, item: Option<Id>) -> Event {
    Event::ActivityLog {
        text: text.into(),
        severity: "info".into(),
        kind: kind.into(),
        overview: overview.map(str::to_owned),
        item,
        user: None,
        play: None,
    }
}

pub fn brief(state: RequestState, updated_at: i64) -> RequestBrief {
    RequestBrief {
        state,
        title: "Dune".into(),
        year: Some(2021),
        user: "anna".into(),
        updated_at,
    }
}
