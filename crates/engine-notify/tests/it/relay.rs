//! The way of a notice to a phone, against a fake relay that checks what the real one checks
//! (`relay/README.md`) and answers from a script. The clock is set by hand; nothing sleeps.
//! `crates/engine-server/tests/it/notice_push.rs` runs the same way through the real relay.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signature, VerifyingKey};
use engine_domain::notice::{NewNotice, Notice, NoticeRepo};
use engine_domain::{EngineError, Id, NotifyEvent, SettingRepo};
use engine_notify::{
    Gate, ItemBrief, Lookup, NewDevice, NoticeFacts, Notices, NoticesConfig, Relay, RelayConfig,
    RelayState, RelayTiming, RequestBrief, check_relay_url, engine_id, envelope,
};
use engine_requests::crypto::Seal;
use engine_testkit::{FakeEventSink, FakeNotices, FakeRepos};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const T0: i64 = 1_800_000_000_000;
const ANN: u8 = 1;
const PHONE: [u8; 32] = [0x42; 32];

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

struct Push {
    handle: String,
    blob: String,
    raw: String,
    ts: i64,
}

type Scripted = (u16, Value, Option<u64>);

struct FakeRelay {
    clock: Arc<AtomicI64>,
    /// Seconds its clock is ahead of the engine's.
    ahead: AtomicI64,
    engines: Mutex<HashMap<String, VerifyingKey>>,
    used: Mutex<HashSet<String>>,
    pushes: Mutex<Vec<Push>>,
    /// Every request, refused ones too.
    calls: Mutex<Vec<&'static str>>,
    script: Mutex<VecDeque<Scripted>>,
    /// Accepts and never answers.
    silent: AtomicBool,
    /// Runs once while the relay holds a request of this route, before it answers.
    during: Mutex<Option<(&'static str, Hook)>>,
}

type Hook = Box<dyn FnOnce() + Send>;

fn reply((status, body, wait): Scripted) -> Response {
    let mut r = (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response();
    if let Some(s) = wait {
        r.headers_mut().insert("retry-after", s.into());
    }
    r
}

fn refuse(status: u16, word: &str) -> Response {
    reply((status, json!({"error": word}), None))
}

async fn engines(State(f): State<Arc<FakeRelay>>, body: Bytes) -> Response {
    f.calls.lock().unwrap().push("engines");
    f.happens("engines");
    if let Some(s) = f.scripted("engines") {
        return reply(s);
    }
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_object().unwrap().len(), 2);
    let public: [u8; 32] = B64
        .decode(v["pub"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let pow = v["pow"].as_str().unwrap();
    let hash = Sha256::digest([public.as_slice(), pow.as_bytes()].concat());
    if hash[0] != 0 || hash[1] != 0 || hash[2] >> 4 != 0 {
        return refuse(400, "bad_pow");
    }
    let id = engine_id(&public);
    f.engines
        .lock()
        .unwrap()
        .insert(id.clone(), VerifyingKey::from_bytes(&public).unwrap());
    reply((200, json!({"engineId": id}), None))
}

async fn push(State(f): State<Arc<FakeRelay>>, h: HeaderMap, body: Bytes) -> Response {
    f.calls.lock().unwrap().push("push");
    f.happens("push");
    if f.silent.load(Ordering::SeqCst) {
        std::future::pending::<()>().await;
    }
    let text = |k: &str| h.get(k).unwrap().to_str().unwrap().to_owned();
    assert_eq!(text("content-type"), "application/json");
    assert!(body.len() <= 2048);
    let ts: i64 = text("x-ts").parse().unwrap();
    let now = f.clock.load(Ordering::SeqCst) / 1000 + f.ahead.load(Ordering::SeqCst);
    if (now - ts).abs() > 120 {
        return reply((401, json!({"error": "bad_clock", "now": now}), None));
    }
    let Some(key) = f.engines.lock().unwrap().get(&text("x-engine")).copied() else {
        return refuse(401, "unknown_engine");
    };
    let hash: String = Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let message = format!("swiftly-relay-v1\nPOST\n/v1/push\n{ts}\n{hash}");
    let sig = Signature::from_slice(&B64.decode(text("x-sig")).unwrap()).unwrap();
    if key.verify_strict(message.as_bytes(), &sig).is_err() {
        return refuse(401, "bad_signature");
    }
    if !f.used.lock().unwrap().insert(message) {
        return refuse(401, "replayed");
    }
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_object().unwrap().len(), 2);
    assert_eq!(v["blob"].as_object().unwrap().len(), 4);
    f.pushes.lock().unwrap().push(Push {
        handle: v["device"].as_str().unwrap().into(),
        blob: v["blob"].to_string(),
        raw: String::from_utf8(body.to_vec()).unwrap(),
        ts,
    });
    let s = f.scripted("push");
    reply(s.unwrap_or((200, json!({"ok": true}), None)))
}

impl FakeRelay {
    fn happens(&self, route: &str) {
        let hook = self
            .during
            .lock()
            .unwrap()
            .take_if(|(r, _)| *r == route)
            .map(|(_, h)| h);
        if let Some(h) = hook {
            h();
        }
    }
    fn during(&self, route: &'static str, f: impl FnOnce() + Send + 'static) {
        *self.during.lock().unwrap() = Some((route, Box::new(f)));
    }
    /// Lines whose body names no route are for pushes; `engines` ones say so.
    fn scripted(&self, route: &str) -> Option<Scripted> {
        let mut s = self.script.lock().unwrap();
        let for_engines = s.front()?.1["for"] == "engines";
        (for_engines == (route == "engines")).then(|| s.pop_front())?
    }
    fn say(&self, status: u16, body: Value) {
        self.script.lock().unwrap().push_back((status, body, None));
    }
    fn wait(&self, body: Value, s: u64) {
        self.script.lock().unwrap().push_back((429, body, Some(s)));
    }
    fn count(&self, what: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| **c == what)
            .count()
    }
}

struct Nothing;
impl Lookup for Nothing {
    fn item(&self, _: Id) -> Option<ItemBrief> {
        None
    }
    fn request(&self, _: Id) -> Option<RequestBrief> {
        None
    }
}
impl NoticeFacts for Nothing {
    fn open_titles(&self, _: Id, titles: &[Id]) -> HashSet<Id> {
        titles.iter().copied().collect()
    }
    fn may_see(&self, _: Id, rows: &[Notice]) -> Vec<bool> {
        vec![true; rows.len()]
    }
    fn administrators(&self) -> Vec<Id> {
        vec![id(ANN)]
    }
}

struct Rig {
    n: Notices,
    relay: Relay,
    repo: FakeNotices,
    settings: Arc<FakeRepos>,
    clock: Arc<AtomicI64>,
    url: Arc<Mutex<Option<String>>>,
    gate: Arc<Mutex<Gate>>,
    /// Runs whenever the relay asks whether a phone may get something.
    on_gate: OnGate,
    states: Arc<Mutex<Vec<RelayState>>>,
    fake: Arc<FakeRelay>,
}

type OnGate = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

#[allow(clippy::too_many_arguments)]
fn relay(
    repo: &FakeNotices,
    settings: &Arc<FakeRepos>,
    clock: &Arc<AtomicI64>,
    url: &Arc<Mutex<Option<String>>>,
    gate: &Arc<Mutex<Gate>>,
    states: &Arc<Mutex<Vec<RelayState>>>,
    on_gate: &OnGate,
    request: Duration,
) -> Relay {
    let h = Arc::clone(on_gate);
    let (c, u, g, s) = (
        Arc::clone(clock),
        Arc::clone(url),
        Arc::clone(gate),
        Arc::clone(states),
    );
    Relay::new(RelayConfig {
        repo: Arc::new(repo.clone()),
        settings: Arc::clone(settings) as Arc<dyn SettingRepo>,
        seal: Seal::new(b"master"),
        clock: Arc::new(move || c.load(Ordering::SeqCst)),
        url: Arc::new(move || Ok(u.lock().unwrap().clone())),
        gate: Arc::new(move |_, _| {
            if let Some(f) = h.lock().unwrap().as_ref() {
                f();
            }
            *g.lock().unwrap()
        }),
        on_state: Arc::new(move |x| s.lock().unwrap().push(x)),
        timing: RelayTiming {
            request,
            ..RelayTiming::default()
        },
    })
    .unwrap()
}

fn serve(l: tokio::net::TcpListener, fake: &Arc<FakeRelay>) {
    let app = Router::new()
        .route("/relay/v1/engines", post(engines))
        .route("/relay/v1/push", post(push))
        .with_state(Arc::clone(fake));
    tokio::spawn(async move { axum::serve(l, app).await });
}

async fn rig() -> Rig {
    rig_with(Duration::from_millis(700)).await
}

async fn rig_with(request: Duration) -> Rig {
    let clock = Arc::new(AtomicI64::new(T0));
    let fake = Arc::new(FakeRelay {
        clock: Arc::clone(&clock),
        ahead: AtomicI64::new(0),
        engines: Mutex::default(),
        used: Mutex::default(),
        pushes: Mutex::default(),
        calls: Mutex::default(),
        script: Mutex::default(),
        silent: AtomicBool::new(false),
        during: Mutex::default(),
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/relay", l.local_addr().unwrap());
    serve(l, &fake);
    let repo = FakeNotices::new();
    let settings = Arc::new(FakeRepos::new());
    let url = Arc::new(Mutex::new(Some(url)));
    let gate = Arc::new(Mutex::new(Gate::Open));
    let states: Arc<Mutex<Vec<RelayState>>> = Arc::default();
    let on_gate = OnGate::default();
    let relay = relay(
        &repo, &settings, &clock, &url, &gate, &states, &on_gate, request,
    );
    let c = Arc::clone(&clock);
    let n = Notices::new(NoticesConfig {
        repo: Arc::new(repo.clone()),
        lookup: Arc::new(Nothing),
        facts: Arc::new(Nothing),
        sink: Arc::new(FakeEventSink::new()),
        clock: Arc::new(move || c.load(Ordering::SeqCst)),
        quiet: Duration::from_millis(10),
    })
    .with_relay(relay.clone());
    Rig {
        n,
        relay,
        repo,
        settings,
        clock,
        url,
        gate,
        on_gate,
        states,
        fake,
    }
}

impl Rig {
    /// A phone that asked for pushes; its id.
    fn phone(&self, handle: &str) -> Id {
        let (d, _) = self
            .n
            .register_device(
                id(ANN),
                &NewDevice {
                    platform: "ios".into(),
                    app: "ios-player".into(),
                    name: "iPhone".into(),
                    ..NewDevice::default()
                },
            )
            .unwrap();
        self.handle(d.id, handle);
        d.id
    }
    fn handle(&self, d: Id, handle: &str) {
        let key = B64.encode(envelope::public_key(&PHONE));
        self.n
            .set_device_push(id(ANN), d, Some((handle, &key)))
            .unwrap();
    }
    /// A film the person asked for is there.
    fn notice(&self) -> Notice {
        let row = NewNotice {
            user_id: id(ANN),
            event: NotifyEvent::RequestAvailable,
            item_id: None,
            request_id: None,
            issue_id: None,
            args: json!({"title": "Dune"}),
            created_at: self.clock.load(Ordering::SeqCst),
        };
        let n = self.repo.insert(&row).unwrap().unwrap();
        self.relay.queue(&n);
        self.pass(10_000);
        n
    }
    fn pass(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
    fn sent(&self) -> usize {
        self.fake.pushes.lock().unwrap().len()
    }
    /// What the phone reads out of push `i`.
    fn read(&self, i: usize, device: Id) -> Value {
        let engine: [u8; 32] = B64
            .decode(self.relay.notice_key())
            .unwrap()
            .try_into()
            .unwrap();
        let blob = self.fake.pushes.lock().unwrap()[i].blob.clone();
        let text = envelope::open(&PHONE, &engine, &device.to_string(), &blob).expect("opens");
        serde_json::from_str(&text).unwrap()
    }
}

#[tokio::test]
async fn a_notice_reaches_the_phone_encrypted_and_registers_the_engine_by_itself() {
    let r = rig().await;
    let d = r.phone("handle-1");
    r.n.set_device_lang(id(ANN), d, "en-GB").unwrap();
    r.n.set_settings(id(ANN), &[("update_available".into(), None, Some(true))])
        .unwrap();
    r.n.on_update_available("9.9-geheim");
    // The open app gets three seconds to say that it has it.
    assert_eq!(r.relay.run_due().await, Some(Duration::from_secs(3)));
    r.pass(2_999);
    r.relay.run_due().await;
    assert!(r.fake.calls.lock().unwrap().is_empty());
    r.pass(1);
    assert_eq!(r.relay.run_due().await, None);
    assert_eq!(
        *r.fake.calls.lock().unwrap(),
        ["push", "engines", "push"],
        "unknown there: registers, then sends"
    );
    let v = r.read(0, d);
    let row = &r.repo.all()[0];
    assert_eq!(v["id"], row.id);
    assert_eq!(v["event"], "update_available");
    assert_eq!(v["title"], "New version of Swiftly Engine: 9.9-geheim");
    assert_eq!(v["createdAt"], T0);
    {
        let p = &r.fake.pushes.lock().unwrap()[0];
        assert_eq!(p.handle, "handle-1");
        for secret in ["geheim", "update", "Swiftly", "iPhone", &d.to_string()] {
            assert!(!p.raw.contains(secret), "{secret} is readable");
        }
    }
    assert!(r.repo.pushes().is_empty());
    assert_eq!(*r.states.lock().unwrap(), [RelayState::Ok]);

    // The relay forgets an engine after 90 days without a push: the same path again, with the
    // proof of work that was kept.
    r.fake.engines.lock().unwrap().clear();
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), 2);
    assert_eq!(r.fake.count("engines"), 2);
}

#[tokio::test]
async fn an_app_that_has_the_notice_gets_no_push() {
    let r = rig().await;
    let d = r.phone("h");
    let n = r.n.send_test(id(ANN)).unwrap();
    r.n.ack(d, n.id).unwrap();
    r.pass(60_000);
    assert_eq!(r.relay.run_due().await, None);
    // Read elsewhere, switched off: nothing either.
    let n = r.n.send_test(id(ANN)).unwrap();
    r.n.read(id(ANN), &[n.id]).unwrap();
    r.pass(60_000);
    r.relay.run_due().await;
    let alert = |on| {
        r.n.set_settings(id(ANN), &[("update_available".into(), None, Some(on))])
    };
    alert(false).unwrap();
    r.n.on_update_available("1");
    assert!(r.repo.pushes().is_empty(), "no alert, no push");
    alert(true).unwrap();
    r.n.on_update_available("2");
    assert_eq!(r.repo.pushes().len(), 1);
    alert(false).unwrap();
    r.pass(60_000);
    r.relay.run_due().await;
    // Another person's phone never gets it, also not when it is the only one.
    let bob = id(ANN + 1);
    let (b, _) = r.n.add_device(bob, "ios", "ios-player", "Bob").unwrap();
    let key = B64.encode(envelope::public_key(&PHONE));
    r.n.set_device_push(bob, b.id, Some(("bob", &key))).unwrap();
    alert(true).unwrap();
    r.n.on_update_available("2b");
    let to: Vec<Id> = r.repo.pushes().iter().map(|p| p.1).collect();
    assert_eq!(to, [d]);
    let n = r.repo.all().last().unwrap().id;
    assert!(r.n.ack(b.id, n).is_err(), "nor can it confirm it");
    alert(false).unwrap();
    r.pass(60_000);
    r.relay.run_due().await;
    // The device was removed while its push waited.
    alert(true).unwrap();
    r.n.on_update_available("3");
    r.n.delete_device(id(ANN), d).unwrap();
    r.pass(60_000);
    r.relay.run_due().await;
    assert!(r.fake.calls.lock().unwrap().is_empty());
    assert!(r.repo.pushes().is_empty());
}

#[tokio::test]
async fn a_failed_push_is_repeated_with_the_same_message_and_then_given_up() {
    let r = rig().await;
    let d = r.phone("h");
    r.fake.say(
        504,
        json!({"error": "apns", "apnsStatus": 0, "retry": true}),
    );
    r.fake.say(500, json!({"error": "internal"}));
    r.fake.say(
        502,
        json!({"error": "apns", "apnsStatus": 500, "retry": true}),
    );
    r.fake.say(503, json!({"error": "not_ready"}));
    r.fake.say(504, json!({"error": "apns"}));
    r.notice();
    let mut waits = Vec::new();
    for _ in 0..5 {
        r.relay.run_due().await;
        let (_, _, _, next) = r.repo.pushes()[0];
        waits.push((next - r.clock.load(Ordering::SeqCst)) / 1000);
        // Not a moment earlier.
        let before = r.fake.count("push");
        r.pass(waits.last().unwrap() * 1000 - 1);
        r.relay.run_due().await;
        assert_eq!(r.fake.count("push"), before);
        r.pass(1);
    }
    assert_eq!(waits, [5, 30, 300, 1800, 10800]);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 6);
    {
        let p = r.fake.pushes.lock().unwrap();
        assert!(p.iter().all(|x| x.blob == p[0].blob), "one message");
        let times: HashSet<i64> = p.iter().map(|x| x.ts).collect();
        assert_eq!(times.len(), 6, "six signatures");
    }
    r.read(5, d);
    assert!(r.repo.pushes().is_empty());

    // The sixth failure ends it.
    for _ in 0..6 {
        r.fake.say(
            502,
            json!({"error": "apns", "apnsStatus": 503, "retry": true}),
        );
    }
    r.notice();
    for _ in 0..10 {
        r.relay.run_due().await;
        r.pass(3 * 3_600_000);
    }
    assert_eq!(r.sent(), 12);
    assert!(r.repo.pushes().is_empty());

    // What Apple refuses for good is not repeated, nor is a mistake of ours.
    for (status, body) in [
        (
            502,
            json!({"error": "apns", "apnsStatus": 400, "retry": false}),
        ),
        (400, json!({"error": "bad_blob"})),
        (413, json!({"error": "too_large"})),
    ] {
        r.fake.say(status, body);
        r.notice();
        r.relay.run_due().await;
        assert!(r.repo.pushes().is_empty(), "{status}");
    }
    assert_eq!(r.sent(), 15);
}

#[tokio::test]
async fn a_full_relay_is_asked_again_when_it_said_so() {
    let r = rig().await;
    r.phone("h");
    r.fake
        .wait(json!({"error": "rate_limited", "retryAfter": 1200}), 1200);
    r.notice();
    r.relay.run_due().await;
    // A second notice of that phone waits as well.
    r.notice();
    r.pass(3_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 1, "also when it was written after the refusal");
    r.pass(1_200_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 3);
    assert!(r.repo.pushes().is_empty());

    // Two that are due together: the second is held with the first and costs no request.
    r.fake.wait(json!({"error": "rate_limited"}), 60);
    r.notice();
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), 4);
    let now = r.clock.load(Ordering::SeqCst);
    assert!(
        r.repo
            .pushes()
            .iter()
            .all(|p| p.2 == 0 && p.3 == now + 60_000)
    );

    // No room for new engines: nobody's push goes before that.
    let r = rig().await;
    r.phone("h");
    r.phone("h2");
    r.fake
        .wait(json!({"for": "engines", "error": "rate_limited"}), 3600);
    r.notice();
    r.relay.run_due().await;
    assert_eq!(*r.fake.calls.lock().unwrap(), ["push", "engines"]);
    r.pass(3_599_000);
    r.relay.run_due().await;
    assert_eq!(r.fake.calls.lock().unwrap().len(), 2);
    r.pass(1_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 2);
}

#[tokio::test]
async fn a_phone_that_is_gone_is_forgotten_unless_it_came_back() {
    let r = rig().await;
    let d = r.phone("old");
    let push_of = || r.repo.devices(id(ANN)).unwrap()[0].push.clone();
    // Apple's word is older than the handle: the app was installed again meanwhile.
    r.fake
        .say(410, json!({"error": "device_gone", "since": T0 / 1000 - 5}));
    r.notice();
    r.relay.run_due().await;
    assert!(push_of().is_some());
    assert_eq!(r.repo.pushes().len(), 1);
    // A new handle goes out with the next attempt, encrypted again.
    r.handle(d, "new");
    r.pass(5_000);
    r.relay.run_due().await;
    assert_eq!(r.fake.pushes.lock().unwrap()[1].handle, "new");
    r.read(1, d);
    for body in [
        json!({"error": "device_gone", "reason": "Unregistered", "since": T0 / 1000 + 999}),
        json!({"error": "device_gone", "reason": "Revoked"}),
    ] {
        r.handle(d, "new");
        r.fake.say(410, body);
        r.notice();
        r.relay.run_due().await;
        assert_eq!(push_of(), None);
        assert!(r.repo.pushes().is_empty());
    }
    // Still registered for the bell; a notice just queues nothing.
    r.notice();
    assert!(r.repo.pushes().is_empty());
    assert_eq!(r.repo.devices(id(ANN)).unwrap().len(), 1);
}

#[tokio::test]
async fn a_wrong_clock_is_said_and_does_not_stop_the_notices() {
    let r = rig().await;
    r.phone("h");
    r.fake.ahead.store(3600, Ordering::SeqCst);
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), 1);
    assert_eq!(r.relay.state(), RelayState::WrongClock(3600));
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), 2);
    // Set right: the warning goes.
    r.fake.ahead.store(0, Ordering::SeqCst);
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), 3);
    assert_eq!(r.relay.state(), RelayState::Ok);
}

#[tokio::test]
async fn a_dead_relay_is_left_alone_and_nothing_is_lost() {
    let r = rig().await;
    r.phone("h");
    // Nothing listens there yet: bound, so nobody else takes the port, but every connection is refused.
    let port = tokio::net::TcpSocket::new_v4().unwrap();
    port.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let url = format!("http://{}/relay", port.local_addr().unwrap());
    *r.url.lock().unwrap() = Some(url);
    for _ in 0..8 {
        r.notice();
    }
    r.relay.run_due().await;
    assert_eq!(r.relay.state(), RelayState::Unreachable);
    let tried = r.repo.pushes().iter().filter(|p| p.2 > 0).count();
    assert_eq!(tried, 5, "five in a row, then a break");
    serve(port.listen(64).unwrap(), &r.fake);
    r.pass(299_000);
    assert!(r.relay.run_due().await.unwrap() <= Duration::from_secs(1));
    assert!(r.fake.calls.lock().unwrap().is_empty());
    // One look after the break; it answers, so everything goes.
    r.pass(1_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 8);
    assert_eq!(r.relay.state(), RelayState::Ok);

    // Still dead after a break: one more try, then the next break.
    for _ in 0..7 {
        r.fake.say(404, json!({}));
    }
    for _ in 0..7 {
        r.notice();
    }
    r.relay.run_due().await;
    assert_eq!(r.sent(), 13);
    r.pass(300_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 14);
    // A day later it is no news any more.
    r.pass(86_400_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 14);
    assert!(r.repo.pushes().is_empty());
}

#[tokio::test]
async fn a_restart_sends_the_same_message_with_the_same_identity() {
    let r = rig().await;
    let d = r.phone("h");
    r.fake.say(503, json!({"error": "not_ready"}));
    r.notice();
    r.relay.run_due().await;
    let again = relay(
        &r.repo,
        &r.settings,
        &r.clock,
        &r.url,
        &r.gate,
        &r.states,
        &r.on_gate,
        Duration::from_millis(700),
    );
    assert_eq!(again.notice_key(), r.relay.notice_key());
    assert_eq!(again.engine_id(), r.relay.engine_id());
    r.pass(5_000);
    again.run_due().await;
    let (a, b) = {
        let p = r.fake.pushes.lock().unwrap();
        (p[0].blob.clone(), p[1].blob.clone())
    };
    assert_eq!(a, b);
    r.read(1, d);
    // The private keys are not readable in the settings.
    let stored = SettingRepo::get(&*r.settings, "notify.relay_keys_sealed")
        .unwrap()
        .unwrap();
    assert!(!stored.as_str().unwrap().contains("sign"));
    let raw = B64.decode(stored.as_str().unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("notice"));
}

#[tokio::test]
async fn nothing_leaves_while_the_switch_is_off() {
    let r = rig().await;
    r.phone("h");
    assert!(r.relay.engine_id().is_some());
    r.notice();
    assert_eq!(r.repo.pushes().len(), 1);
    let on = r.url.lock().unwrap().take();
    r.relay.run_due().await;
    r.relay.settings_changed();
    assert!(r.repo.pushes().is_empty(), "what waited is dropped");
    assert_eq!(r.relay.engine_id(), None);
    r.notice();
    r.pass(60_000);
    assert_eq!(r.relay.run_due().await, None);
    assert!(r.repo.pushes().is_empty());
    // Off while the relay holds the first request: no registration, no second try.
    *r.url.lock().unwrap() = on.clone();
    r.relay.settings_changed();
    r.notice();
    let (url, relay) = (Arc::clone(&r.url), r.relay.clone());
    r.fake.during("push", move || {
        *url.lock().unwrap() = None;
        relay.settings_changed();
    });
    r.relay.run_due().await;
    assert_eq!(*r.fake.calls.lock().unwrap(), ["push"]);
    assert!(r.repo.pushes().is_empty());
    r.fake.calls.lock().unwrap().clear();
    // On again: no burst of old ones, the next one goes.
    *r.url.lock().unwrap() = on;
    r.relay.settings_changed();
    r.relay.run_due().await;
    assert!(r.fake.calls.lock().unwrap().is_empty());
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), 1);
}

#[tokio::test]
async fn the_hours_hold_on_the_way_to_the_phone() {
    let r = rig().await;
    r.phone("h");
    *r.gate.lock().unwrap() = Gate::Later;
    r.notice();
    for _ in 0..30 {
        assert_eq!(r.relay.run_due().await, Some(Duration::from_secs(60)));
        r.pass(60_000);
    }
    assert!(r.fake.calls.lock().unwrap().is_empty());
    *r.gate.lock().unwrap() = Gate::Open;
    r.relay.run_due().await;
    assert_eq!(r.sent(), 1);
    // A disabled account hears nothing, also later.
    *r.gate.lock().unwrap() = Gate::Never;
    r.notice();
    r.relay.run_due().await;
    *r.gate.lock().unwrap() = Gate::Open;
    r.relay.run_due().await;
    assert_eq!(r.sent(), 1);
}

/// The relay takes the request and never answers: writing notices goes on at once, and the thread
/// ends at once when the server stops.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_relay_holds_up_nobody() {
    let r = rig().await;
    r.phone("h");
    r.fake.silent.store(true, Ordering::SeqCst);
    r.notice();
    r.relay.start();
    let start = Instant::now();
    while r.fake.count("push") == 0 {
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let start = Instant::now();
    for _ in 0..20 {
        r.notice();
    }
    r.relay.stop();
    assert!(start.elapsed() < Duration::from_millis(300), "{start:?}");
    r.fake.silent.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(r.fake.count("push"), 1, "stopped is stopped");
    assert_eq!(r.repo.pushes().len(), 21, "all wait for the next start");
}

#[test]
fn a_test_notice_can_be_sent_every_ten_seconds() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = rt.block_on(rig());
    r.n.send_test(id(ANN)).unwrap();
    r.pass(8_500);
    match r.n.send_test(id(ANN)) {
        Err(EngineError::Busy { retry_after }) => assert_eq!(retry_after.as_secs(), 2),
        other => panic!("{other:?}"),
    }
    r.n.send_test(id(2)).unwrap();
    r.pass(1_500);
    r.n.send_test(id(ANN)).unwrap();
    let rows = r.repo.all();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|n| n.event == NotifyEvent::Test));
}

#[test]
fn the_address_of_a_relay_is_https_or_this_machine() {
    for (text, want) in [
        (
            "https://swiftlyplayer.com/relay/",
            "https://swiftlyplayer.com/relay",
        ),
        (" https://relay.example ", "https://relay.example"),
        ("http://127.0.0.1:18180", "http://127.0.0.1:18180"),
        ("http://localhost:8080/relay", "http://localhost:8080/relay"),
    ] {
        assert_eq!(check_relay_url(text).as_deref(), Ok(want));
    }
    for bad in [
        "http://swiftlyplayer.com/relay",
        "http://192.168.1.2/relay",
        "https://user:pw@relay.example",
        "https://relay.example/?a=1",
        "https://169.254.169.254/",
        "ftp://relay.example",
        "relay",
        "",
    ] {
        assert!(check_relay_url(bad).is_err(), "{bad}");
    }
}

/// Whatever ends a notice while the relay holds a request: no other call follows, no registration
/// and no second try, and what was closed for good is not sent later either.
#[tokio::test]
async fn between_two_calls_everything_is_asked_again() {
    type End = fn(&Rig);
    let ends: [(&str, End); 6] = [
        ("off", |r| {
            *r.url.lock().unwrap() = None;
            r.relay.settings_changed();
        }),
        ("another relay", |r| {
            *r.url.lock().unwrap() = Some("http://127.0.0.1:9/other".into());
            r.relay.settings_changed();
        }),
        ("signed out", |r| {
            let d = r.repo.devices(id(ANN)).unwrap()[0].id;
            r.n.delete_device(id(ANN), d).unwrap();
        }),
        ("read", |r| {
            let n = r.repo.all()[0].id;
            r.n.read(id(ANN), &[n]).unwrap();
        }),
        ("disabled", |r| *r.gate.lock().unwrap() = Gate::Never),
        ("closed", |r| *r.gate.lock().unwrap() = Gate::Later),
    ];
    for (what, end) in ends {
        for (at, calls) in [("push", vec!["push"]), ("engines", vec!["push", "engines"])] {
            let r = Arc::new(rig().await);
            r.phone("h");
            r.notice();
            let r2 = Arc::clone(&r);
            r.fake.during(at, move || end(&r2));
            r.relay.run_due().await;
            assert_eq!(*r.fake.calls.lock().unwrap(), calls, "{what} at {at}");
            assert_eq!(r.sent(), 0);
            // It counts as no failure of that relay or of the next one.
            assert_ne!(r.relay.state(), RelayState::Unreachable);
            assert!(r.repo.pushes().iter().all(|p| p.2 == 0), "{what} at {at}");
        }
        // The same when the relay only disagreed about the time.
        let r = Arc::new(rig().await);
        r.phone("h");
        r.fake.ahead.store(3600, Ordering::SeqCst);
        r.notice();
        let r2 = Arc::clone(&r);
        r.fake.during("push", move || end(&r2));
        r.relay.run_due().await;
        assert_eq!(*r.fake.calls.lock().unwrap(), ["push"], "{what}, clock");
    }
}

/// A notice written after the refusal waits like the ones before it; when the relay says that this
/// server is over a limit, that holds for every phone.
#[tokio::test]
async fn a_wait_of_the_relay_holds_for_later_notices_too() {
    let r = rig().await;
    r.phone("h");
    r.fake.wait(json!({"error": "rate_limited"}), 1200);
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.fake.count("push"), 2, "the first one, once unknown");
    r.notice();
    r.pass(3_000);
    r.relay.run_due().await;
    assert_eq!(r.fake.count("push"), 2, "written after the refusal");
    // Another phone of the person is not held by it.
    r.phone("h2");
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.fake.pushes.lock().unwrap().last().unwrap().handle, "h2");
    r.pass(1_200_000);
    r.relay.run_due().await;
    assert!(r.repo.pushes().is_empty());

    let r = rig().await;
    r.phone("h");
    r.phone("h2");
    r.fake
        .wait(json!({"error": "rate_limited", "scope": "server"}), 600);
    r.notice();
    r.relay.run_due().await;
    r.notice();
    r.pass(3_000);
    r.relay.run_due().await;
    assert_eq!(r.fake.count("push"), 2);
    r.pass(600_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 1 + 4);
}

/// The app hands over a new key in the moment the notice is encrypted for the old one.
#[tokio::test]
async fn a_message_for_the_old_key_is_neither_kept_nor_sent() {
    const NEW: [u8; 32] = [0x77; 32];
    let r = rig().await;
    let d = r.phone("h");
    let n = r.n.clone();
    let once = Mutex::new(Some(()));
    *r.on_gate.lock().unwrap() = Some(Box::new(move || {
        if once.lock().unwrap().take().is_some() {
            let key = B64.encode(envelope::public_key(&NEW));
            n.set_device_push(id(ANN), d, Some(("h", &key))).unwrap();
        }
    }));
    r.notice();
    for _ in 0..3 {
        r.relay.run_due().await;
    }
    let engine: [u8; 32] = B64
        .decode(r.relay.notice_key())
        .unwrap()
        .try_into()
        .unwrap();
    let pushes = r.fake.pushes.lock().unwrap();
    assert_eq!(pushes.len(), 1);
    envelope::open(&NEW, &engine, &d.to_string(), &pushes[0].blob).expect("sealed for the new key");
}

/// How long the old relay wanted to be left alone says nothing about another one, nor about a phone
/// that registered there again.
#[tokio::test]
async fn another_relay_and_another_handle_start_clean() {
    let (r, b) = (rig().await, rig().await);
    let d = r.phone("h");
    let full = || r.fake.wait(json!({"error": "rate_limited"}), 80_000);
    full();
    r.notice();
    r.relay.run_due().await;
    let asked = r.fake.count("push");
    // The same relay, switched off and on: it is still waiting.
    r.relay.settings_changed();
    r.pass(3_000);
    r.relay.run_due().await;
    assert_eq!(r.fake.count("push"), asked, "still the same relay");
    // Another one.
    let old = r.url.lock().unwrap().clone();
    *r.url.lock().unwrap() = b.url.lock().unwrap().clone();
    r.relay.settings_changed();
    r.relay.run_due().await;
    assert_eq!(b.sent(), 1, "what waited goes to the new one");
    r.notice();
    r.relay.run_due().await;
    assert_eq!(b.sent(), 2, "and what comes later");
    // Back, full again, and the phone brings a new handle.
    *r.url.lock().unwrap() = old;
    r.relay.settings_changed();
    full();
    r.notice();
    r.relay.run_due().await;
    let sent = r.sent();
    r.handle(d, "h");
    r.pass(3_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), sent, "the same handle is no new one");
    r.handle(d, "h-new");
    r.pass(3_000);
    r.relay.run_due().await;
    assert_eq!(r.sent(), sent + 1);
    r.notice();
    r.relay.run_due().await;
    assert_eq!(r.sent(), sent + 2);
}

/// The switch goes off, or the person is gone, while the connection is still being made: it is given
/// up, and nothing is sent once the other side is ready.
#[tokio::test]
async fn a_connection_that_is_not_there_yet_is_given_up() {
    use tokio::io::AsyncReadExt;
    type End = fn(&Rig);
    let ends: [(&str, End); 3] = [
        ("off", |r| {
            *r.url.lock().unwrap() = None;
            r.relay.settings_changed();
        }),
        ("signed out", |r| {
            let d = r.repo.devices(id(ANN)).unwrap()[0].id;
            r.n.delete_device(id(ANN), d).unwrap();
        }),
        ("disabled", |r| *r.gate.lock().unwrap() = Gate::Never),
    ];
    for (what, end) in ends {
        let r = rig_with(Duration::from_secs(20)).await;
        // It takes the connection and never answers the first word of TLS.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *r.url.lock().unwrap() = Some(format!("https://{}", l.local_addr().unwrap()));
        r.phone("h");
        r.notice();
        let relay = r.relay.clone();
        let round = tokio::spawn(async move { relay.run_due().await });
        let (mut peer, _) = l.accept().await.unwrap();
        end(&r);
        let start = Instant::now();
        tokio::time::timeout(Duration::from_secs(3), round)
            .await
            .unwrap_or_else(|_| panic!("{what}: still waiting"))
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(3), "{what}");
        // Closed from the engine's side after the first word.
        let mut said = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), peer.read_to_end(&mut said))
            .await
            .unwrap_or_else(|_| panic!("{what}: the connection is still open"))
            .ok();
        assert_ne!(r.relay.state(), RelayState::Unreachable, "{what}");
    }
}

/// Test notices are few, so they never use up what the relay takes from this server in a day.
#[tokio::test]
async fn test_notices_have_a_small_allowance() {
    let r = rig().await;
    for n in 0..6 {
        r.phone(&format!("h{n}"));
        r.pass(1_000);
    }
    let day = 86_400_000;
    let mut taken = 0;
    for _ in 0..60 {
        match r.n.send_test(id(ANN)) {
            Ok(_) => taken += 1,
            Err(EngineError::Busy { retry_after }) => {
                assert!(retry_after.as_secs() > 60 && retry_after.as_secs() <= 86_400);
            }
            Err(e) => panic!("{e}"),
        }
        r.pass(10_000);
    }
    assert_eq!(taken, 5);
    r.relay.run_due().await;
    assert_eq!(r.sent(), 5 * 4, "the four phones used last");
    let to: HashSet<String> = {
        let p = r.fake.pushes.lock().unwrap();
        p.iter().map(|p| p.handle.clone()).collect()
    };
    assert_eq!(to, ["h2", "h3", "h4", "h5"].map(str::to_owned).into());
    // Others are not held by it, and the next day it is there again.
    r.n.send_test(id(2)).unwrap();
    r.pass(day);
    r.n.send_test(id(ANN)).unwrap();
}
