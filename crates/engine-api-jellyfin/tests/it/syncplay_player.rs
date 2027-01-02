//! Watching together as Swiftly Player does it: invented people whose apps follow the rules of the
//! player's own session (`swiftly-sync`: what it asks, in which order, when it reports, how long it
//! is patient), each with a wrong clock and a slow line of its own, against a served engine.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{self, World, get};

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use engine_core::syncplay::Kind;
use engine_domain::{NewUser, Policy, SyncPlayAccess, UserRepo};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

/// How far two apps may be apart. The player itself leaves up to 0.4 s (`JUMP_LIMIT`).
const TOGETHER: f64 = 0.4;
/// 01.01.2027 20:00 UTC: where the invented evening begins.
const EVENING: f64 = 1_798_833_600.0;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The true time of the evening, in seconds.
fn truth() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    EVENING + START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn time_text(s: f64) -> String {
    swiftly_proto::time::format_unix_ms((s * 1000.0).round() as i64)
}

fn time_read(v: &Value) -> f64 {
    let t = v.as_str().expect("a time");
    let (whole, frac) = t.trim_end_matches('Z').split_once('.').unwrap_or((t, "0"));
    let whole = seconds_of(whole);
    whole + format!("0.{frac}").parse::<f64>().unwrap()
}

/// Seconds of `2027-01-01T20:00:00`: every time of these tests lies within two days of the start.
fn seconds_of(t: &str) -> f64 {
    let n = |a: usize, b: usize| t[a..b].parse::<f64>().unwrap();
    assert_eq!(&t[..8], "2027-01-", "{t}");
    EVENING
        + (n(8, 10) - 1.0) * 86_400.0
        + (n(11, 13) - 20.0) * 3600.0
        + n(14, 16) * 60.0
        + n(17, 19)
}

/// The engine the apps talk to; `None` while it restarts.
#[derive(Clone)]
struct House {
    app: Arc<Mutex<Router>>,
    addr: Arc<Mutex<std::net::SocketAddr>>,
}

async fn serve(app: Router) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

impl House {
    async fn of(w: &World) -> House {
        // The server's clock follows the true time.
        let clock = Arc::downgrade(&w.clock);
        clock
            .upgrade()
            .unwrap()
            .store((truth() * 1000.0) as i64, Ordering::SeqCst);
        std::thread::spawn(move || {
            while let Some(c) = clock.upgrade() {
                c.store((truth() * 1000.0) as i64, Ordering::SeqCst);
                drop(c);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        House {
            app: Arc::new(Mutex::new(w.app.clone())),
            addr: Arc::new(Mutex::new(serve(w.app.clone()).await)),
        }
    }

    async fn call(&self, token: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .uri(format!("/{path}"))
            .header("authorization", common::AUTH)
            .header("x-emby-token", token);
        // The player sends its few GETs without and everything else as a POST.
        let posts = !(path == "GetUtcTime" || path == "SyncPlay/List" || path.starts_with("Users"));
        if posts {
            b = b.method("POST");
        }
        let body = match body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let app = self.app.lock().unwrap().clone();
        let r = app.oneshot(b.body(body).unwrap()).await.unwrap();
        let st = r.status();
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

fn ticks(s: f64) -> i64 {
    (s * 10_000_000.0).round() as i64
}

fn seconds(v: &Value) -> f64 {
    v.as_i64().expect("whole ticks") as f64 / 10_000_000.0
}

/// The picture: runs from `pos` since `since`, or stands.
#[derive(Clone, Copy)]
struct Video {
    pos: f64,
    since: f64,
    runs: bool,
    /// The line is too slow until then: the picture stands although it should run.
    dry_until: f64,
}

impl Video {
    fn at(&self, now: f64) -> f64 {
        if self.runs {
            self.pos + (now - self.since.max(self.dry_until)).max(0.0)
        } else {
            self.pos
        }
    }
    fn set(&mut self, pos: f64, runs: bool, now: f64) {
        (self.pos, self.since, self.runs) = (pos, now, runs);
    }
}

#[derive(Clone)]
struct Cmd {
    what: String,
    entry: String,
    when: f64,
    spot: f64,
    emitted: f64,
}

struct Jump {
    target: f64,
    before: f64,
    deadline: f64,
    next: f64,
}

/// One app. Times are the app's own (wrong) clock unless they say otherwise.
struct App {
    skew: f64,
    lag: f64,
    load: f64,
    video: Video,
    title: String,
    entry: String,
    last_update: f64,
    loaded_for: String,
    loading_until: Option<f64>,
    last: Option<Cmd>,
    planned: Option<(f64, Cmd, Option<f64>)>,
    jump: Option<Jump>,
    last_target: f64,
    /// (round trip, server minus own) of the best measurement.
    clock: Option<(f64, f64)>,
    measured: u32,
    measure_at: f64,
    stands_since: Option<f64>,
    last_pos: f64,
    buffers: bool,
    ready_at: Option<f64>,
    group: Option<String>,
    people: Vec<String>,
    log: Vec<String>,
}

enum Ctl {
    Call(&'static str, Value),
    /// The line gives no picture for this many seconds.
    Dry(f64),
    Cut,
    Back,
}

#[derive(Clone)]
struct Person {
    token: String,
    app: Arc<Mutex<App>>,
    ctl: mpsc::UnboundedSender<Ctl>,
}

type Calls = Vec<(&'static str, Value)>;

impl App {
    fn now(&self) -> f64 {
        truth() + self.skew
    }
    fn offset(&self) -> f64 {
        self.clock.map_or(0.0, |c| c.1)
    }
    fn pos(&self) -> f64 {
        self.video.at(truth())
    }
    fn say(&mut self, t: impl Into<String>) {
        self.log.push(t.into());
    }

    /// `POST SyncPlay/Ready` or `Buffering`.
    fn report(&self, ready: bool, runs: bool, spot: Option<f64>) -> (&'static str, Value) {
        let path = if ready {
            "SyncPlay/Ready"
        } else {
            "SyncPlay/Buffering"
        };
        let entry = if self.loaded_for.is_empty() {
            &self.entry
        } else {
            &self.loaded_for
        };
        (
            path,
            json!({
                "When": time_text(self.now() + self.offset()),
                "PositionTicks": ticks(spot.unwrap_or(self.pos())),
                "IsPlaying": runs, "PlaylistItemId": entry,
            }),
        )
    }

    fn hear(&mut self, m: &Value) -> Calls {
        let d = &m["Data"];
        let mut calls = Calls::new();
        match m["MessageType"].as_str().unwrap_or("") {
            "SyncPlayCommand" => {
                let c = Cmd {
                    what: d["Command"].as_str().unwrap().into(),
                    entry: d["PlaylistItemId"].as_str().unwrap().into(),
                    when: time_read(&d["When"]),
                    spot: seconds(&d["PositionTicks"]),
                    emitted: time_read(&d["EmittedAt"]),
                };
                assert!(d["GroupId"].is_string());
                if self.group.is_none() {
                    return calls;
                }
                self.say(format!("> {}", c.what));
                self.last = Some(c.clone());
                if !self.loaded_for.is_empty() && (c.entry == self.loaded_for || c.what == "Stop") {
                    calls.extend(self.start(&c));
                }
            }
            "SyncPlayGroupUpdate" => {
                let inner = &d["Data"];
                let kind = d["Type"].as_str().unwrap();
                match kind {
                    "GroupJoined" => {
                        let id = inner["GroupId"].as_str().unwrap().to_owned();
                        time_read(&inner["LastUpdatedAt"]);
                        self.people = inner["Participants"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|p| p.as_str().unwrap().into())
                            .collect();
                        if self.group.as_ref() != Some(&id) {
                            (self.measured, self.measure_at) = (0, self.now());
                        }
                        self.group = Some(id);
                        self.say("joined");
                    }
                    "GroupLeft" | "NotInGroup" | "GroupDoesNotExist" => {
                        self.say(kind);
                        self.group = None;
                        self.loaded_for.clear();
                        (self.entry, self.last) = (String::new(), None);
                        (self.planned, self.jump, self.loading_until) = (None, None, None);
                    }
                    "UserJoined" => {
                        let n = inner.as_str().unwrap();
                        self.people.push(n.into());
                        self.say(format!("+{n}"));
                    }
                    "UserLeft" => {
                        let n = inner.as_str().unwrap();
                        let i = self.people.iter().position(|p| p == n);
                        self.people.remove(i.expect("was here"));
                        self.say(format!("-{n}"));
                    }
                    "StateUpdate" => {
                        assert!(
                            ["Idle", "Waiting", "Paused", "Playing"]
                                .contains(&inner["State"].as_str().unwrap())
                        );
                        self.say(format!("= {}", inner["State"].as_str().unwrap()));
                    }
                    "PlayQueue" => self.queue(inner),
                    "LibraryAccessDenied" => self.say("no access"),
                    other => panic!("the player does not know {other}"),
                }
            }
            _ => {}
        }
        calls
    }

    fn queue(&mut self, q: &Value) {
        let updated = time_read(&q["LastUpdate"]);
        if updated < self.last_update && !self.entry.is_empty() {
            return;
        }
        self.last_update = updated;
        let Some(cur) = usize::try_from(q["PlayingItemIndex"].as_i64().unwrap())
            .ok()
            .and_then(|i| q["Playlist"].get(i))
        else {
            return;
        };
        let (entry, title) = (
            cur["PlaylistItemId"].as_str().unwrap().to_owned(),
            cur["ItemId"].as_str().unwrap().to_owned(),
        );
        if entry == self.entry && self.loaded_for == entry {
            return;
        }
        self.entry = entry;
        self.loaded_for.clear();
        self.planned = None;
        let here = self.now() + self.offset();
        let start = seconds(&q["StartPositionTicks"]);
        let since = match &self.last {
            Some(c) if c.entry == self.entry && c.emitted >= updated => {
                if c.what == "Unpause" {
                    c.spot + (here - c.when).max(0.0)
                } else {
                    c.spot
                }
            }
            _ if q["IsPlaying"] == true => start + (here - updated).max(0.0),
            _ => start,
        };
        self.say("load");
        self.title = title;
        self.video.set(since, false, truth());
        self.loading_until = Some(self.now() + self.load);
    }

    /// `SyncPlayExecution::of` and `command_start`.
    fn start(&mut self, c: &Cmd) -> Calls {
        (self.planned, self.jump) = (None, None);
        let now = self.now();
        let when = c.when - self.offset();
        let wait = (when - now).max(0.0);
        let mut aim = c.spot;
        if c.what == "Unpause" && wait == 0.0 {
            aim += (now - when).max(0.0);
        }
        let off = (c.what == "Seek" || (aim - self.pos()).abs() > 0.4).then_some(aim);
        if c.what == "Unpause"
            && wait > 0.0
            && let Some(s) = off
        {
            self.video.set(s, self.video.runs, truth());
        }
        if wait > 0.0 {
            self.planned = Some((now + wait, c.clone(), off));
            return Calls::new();
        }
        self.step(c, off, true)
    }

    fn step(&mut self, c: &Cmd, off: Option<f64>, late: bool) -> Calls {
        let real = truth();
        let pos = self.pos();
        self.stands_since = None;
        let was_dry = std::mem::take(&mut self.buffers);
        match c.what.as_str() {
            "Unpause" => self
                .video
                .set(off.filter(|_| late).unwrap_or(pos), true, real),
            "Pause" => {
                self.video.set(off.unwrap_or(pos), false, real);
                if was_dry {
                    self.ready_at = Some(self.now() + 0.5);
                }
            }
            "Seek" => {
                let target = off.unwrap_or(pos);
                self.video.set(target, true, real);
                self.jump = Some(Jump {
                    target,
                    before: pos,
                    deadline: self.now() + 10.0,
                    next: self.now() + 0.1,
                });
            }
            _ => self.video.set(pos, false, real),
        }
        Calls::new()
    }

    /// Everything that is due (`poll` and `player_tick`).
    fn poll(&mut self) -> Calls {
        let mut calls = Calls::new();
        let now = self.now();
        if self.loading_until.is_some_and(|t| now >= t) {
            self.loading_until = None;
            self.loaded_for.clone_from(&self.entry);
            self.video.set(self.video.pos, false, truth());
            calls.push(self.report(true, false, None));
            if let Some(c) = self.last.clone().filter(|c| c.entry == self.loaded_for) {
                calls.extend(self.start(&c));
            }
        }
        if let Some((_, c, off)) = self.planned.take_if(|p| now >= p.0) {
            calls.extend(self.step(&c, off, false));
        }
        let pos = self.pos();
        if let Some(j) = self.jump.as_mut().filter(|j| now >= j.next) {
            let runs = pos > j.before + 0.02 && (pos - j.target).abs() < 3.0;
            let (target, due) = (j.target, runs || now >= j.deadline);
            (j.before, j.next) = (pos, now + 0.1);
            if due {
                self.jump = None;
                self.video.set(pos, false, truth());
                let again = (self.last_target - target).abs() < 0.01;
                self.last_target = target;
                let said = if again || (pos - target).abs() <= 1.0 {
                    target
                } else {
                    pos
                };
                calls.push(self.report(true, false, Some(said)));
            }
        }
        if self.ready_at.take_if(|t| now >= *t).is_some() {
            calls.push(self.report(true, false, None));
        }
        // `BufferGuard`: three seconds without progress although it should run.
        let should = self
            .last
            .as_ref()
            .is_some_and(|c| c.what == "Unpause" && c.when - self.offset() <= now)
            && !self.loaded_for.is_empty();
        let moved = pos - self.last_pos > 0.001;
        self.last_pos = pos;
        if !should || moved {
            self.stands_since = None;
            if should && std::mem::take(&mut self.buffers) {
                calls.push(self.report(true, true, None));
            }
        } else {
            let since = *self.stands_since.get_or_insert(now);
            if !self.buffers && now - since >= 3.0 {
                self.buffers = true;
                calls.push(self.report(false, true, None));
            }
        }
        calls
    }
}

impl Person {
    fn new(house: &House, token: &str, skew: f64, lag: f64, load: f64) -> Person {
        let app = App {
            skew,
            lag,
            load,
            video: Video {
                pos: 0.0,
                since: 0.0,
                runs: false,
                dry_until: 0.0,
            },
            title: String::new(),
            entry: String::new(),
            last_update: 0.0,
            loaded_for: String::new(),
            loading_until: None,
            last: None,
            planned: None,
            jump: None,
            last_target: -1.0,
            clock: None,
            measured: 0,
            measure_at: 0.0,
            stands_since: None,
            last_pos: 0.0,
            buffers: false,
            ready_at: None,
            group: None,
            people: Vec::new(),
            log: Vec::new(),
        };
        let (ctl, rx) = mpsc::unbounded_channel();
        let p = Person {
            token: token.into(),
            app: Arc::new(Mutex::new(app)),
            ctl,
        };
        tokio::spawn(live(house.clone(), p.clone(), rx));
        p
    }

    fn see<T>(&self, f: impl FnOnce(&App) -> T) -> T {
        f(&self.app.lock().unwrap())
    }
    fn ask(&self, path: &'static str, body: Value) {
        self.ctl.send(Ctl::Call(path, body)).unwrap();
    }
    fn title(&self, item: engine_domain::Id) {
        self.ask(
            "SyncPlay/SetNewQueue",
            json!({"PlayingQueue": [item.to_string()], "PlayingItemPosition": 0, "StartPositionTicks": 0}),
        );
    }
    fn runs(&self) -> bool {
        self.see(|a| a.video.runs && a.jump.is_none())
    }
    /// What was heard since the last look.
    fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.app.lock().unwrap().log)
    }
}

async fn connect(house: &House, token: &str) -> Ws {
    let addr = *house.addr.lock().unwrap();
    let url = format!("ws://{addr}/socket?ApiKey={token}&deviceId=dev-1");
    tokio_tungstenite::connect_async(url).await.unwrap().0
}

/// The app runs: its socket, its clock and what the person presses.
async fn live(house: House, me: Person, mut ctl: mpsc::UnboundedReceiver<Ctl>) {
    let mut ws = Some(connect(&house, &me.token).await);
    let mut cut = false;
    let mut post: VecDeque<(f64, Value)> = VecDeque::new();
    let lag = me.see(|a| a.lag);
    let line = Duration::from_secs_f64(lag);
    loop {
        let mut calls = Calls::new();
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(4)) => {}
            c = ctl.recv() => match c {
                None => return,
                Some(Ctl::Call(p, b)) => calls.push((p, b)),
                Some(Ctl::Dry(s)) => {
                    let mut a = me.app.lock().unwrap();
                    let pos = a.pos();
                    let now = truth();
                    let runs = a.video.runs;
                    a.video.set(pos, runs, now);
                    a.video.dry_until = now + s;
                }
                Some(Ctl::Cut) => {
                    (ws, cut) = (None, true);
                    post.clear();
                }
                Some(Ctl::Back) => ws = Some(connect(&house, &me.token).await),
            },
            m = async { ws.as_mut().unwrap().next().await }, if ws.is_some() => match m {
                Some(Ok(Message::Text(t))) => {
                    // The first sign of life after a cut: ask for the old seat.
                    let group = me.see(|a| a.group.clone());
                    if std::mem::take(&mut cut) && let Some(g) = group {
                        calls.push(("SyncPlay/Join", json!({"GroupId": g})));
                        calls.push(("again", Value::Null));
                    }
                    post.push_back((truth() + lag, serde_json::from_str(t.as_str()).unwrap()));
                }
                Some(Ok(_)) => {}
                _ => (ws, cut) = (None, true),
            },
        }
        while post.front().is_some_and(|p| truth() >= p.0) {
            let (_, m) = post.pop_front().unwrap();
            calls.extend(me.app.lock().unwrap().hear(&m));
        }
        calls.extend(me.app.lock().unwrap().poll());
        let due = me.see(|a| a.group.is_some() && a.now() >= a.measure_at);
        if due && ws.is_some() {
            let sent = me.see(App::now);
            tokio::time::sleep(line).await;
            let (_, v) = house.call(&me.token, "GetUtcTime", None).await;
            tokio::time::sleep(line).await;
            let mut a = me.app.lock().unwrap();
            let got = a.now();
            let (r, s) = (
                time_read(&v["RequestReceptionTime"]),
                time_read(&v["ResponseTransmissionTime"]),
            );
            let trip = (got - sent) - (s - r);
            if a.clock.is_none_or(|c| trip < c.0) {
                a.clock = Some((trip, ((r - sent) + (s - got)) / 2.0));
            }
            a.measured += 1;
            a.measure_at = got + if a.measured < 3 { 1.0 } else { 60.0 };
            let ping = (a.clock.unwrap().0 / 2.0 * 1000.0).round() as i64;
            calls.push(("SyncPlay/Ping", json!({"Ping": ping})));
        }
        for (path, body) in calls {
            if path == "again" {
                // Joined again: say where the picture is, as soon as the group answered.
                let runs = me.see(|a| a.video.runs);
                let c = me.see(|a| a.report(true, runs, None));
                house.call(&me.token, c.0, Some(c.1)).await;
                continue;
            }
            tokio::time::sleep(line).await;
            let (st, _) = house.call(&me.token, path, Some(body)).await;
            me.app.lock().unwrap().say(format!(
                "{} {}",
                path.trim_start_matches("SyncPlay/"),
                st.as_u16()
            ));
        }
    }
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(12), "never: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// How far the pictures are apart, looked at for a second while all of them run.
async fn drift(who: &[&Person], what: &str) -> f64 {
    let runs = || who.iter().all(|p| p.runs());
    until(&format!("all run ({what})"), runs).await;
    // The step that started the last one may still wait for the others.
    tokio::time::sleep(Duration::from_millis(900)).await;
    let mut worst: f64 = 0.0;
    for _ in 0..50 {
        assert!(
            runs(),
            "{what}: somebody stands: {:?}",
            who.iter().map(|p| p.heard()).collect::<Vec<_>>()
        );
        let now = truth();
        let at: Vec<f64> = who.iter().map(|p| p.see(|a| a.video.at(now))).collect();
        let (lo, hi) = at
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(*x), h.max(*x)));
        worst = worst.max(hi - lo);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!("drift {what}: {:.0} ms", worst * 1000.0);
    assert!(worst < TOGETHER, "{what}: {worst:.3} s apart");
    worst
}

/// Alice, Bob and Carol, who may all watch the series.
async fn evening() -> (World, House, Vec<Person>) {
    let w = common::world();
    UserRepo::set_policy(&w.repos, w.bob, Policy::default()).unwrap();
    let alice = UserRepo::get(&w.repos, w.alice).unwrap().unwrap();
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "carol".into(),
            password_hash: alice.password_hash,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let house = House::of(&w).await;
    let mut people = Vec::new();
    for (name, skew, lag, load) in [
        ("alice", 0.0, 0.005, 0.2),
        ("bob", 7.5, 0.04, 0.9),
        ("carol", -3.2, 0.08, 0.5),
    ] {
        let t = w.login(name).await;
        people.push(Person::new(&house, &t, skew, lag, load));
    }
    // The player asks for the right before it shows anything.
    let path = format!("Users/{}", w.bob);
    let (_, me) = house.call(&people[1].token, &path, None).await;
    assert_eq!(me["Policy"]["SyncPlayAccess"], "CreateAndJoinGroups");
    (w, house, people)
}

/// Opens a group with a title and lets the others in, as the apps do it.
async fn together(house: &House, people: &[Person], item: engine_domain::Id) {
    let first = &people[0];
    first.ask("SyncPlay/New", json!({"GroupName": "Filmabend"}));
    first.title(item);
    until("the group", || first.see(|a| a.group.is_some())).await;
    until("the first picture", || first.runs()).await;
    for p in &people[1..] {
        let (_, list) = house.call(&p.token, "SyncPlay/List", None).await;
        assert_eq!(list[0]["GroupName"], "Filmabend");
        p.ask("SyncPlay/Join", json!({"GroupId": list[0]["GroupId"]}));
        until("joined", || p.see(|a| a.group.is_some())).await;
        until("the picture", || p.runs()).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_evening_of_two() {
    let (w, house, people) = evening().await;
    let (alice, bob) = (&people[0], &people[1]);
    together(&house, &people[..2], w.ep1).await;
    drift(&[alice, bob], "after the start").await;
    assert_eq!(bob.see(|a| a.people.clone()), ["alice", "bob"]);

    // Pause by one, go on by the other.
    alice.ask("SyncPlay/Pause", Value::Null);
    until("both stand", || !alice.runs() && !bob.runs()).await;
    let apart = (alice.see(App::pos) - bob.see(App::pos)).abs();
    println!("drift while paused: {:.0} ms", apart * 1000.0);
    assert!(apart < TOGETHER);
    bob.ask("SyncPlay/Unpause", Value::Null);
    drift(&[alice, bob], "after a pause").await;

    // A jump.
    bob.ask("SyncPlay/Seek", json!({"PositionTicks": ticks(300.0)}));
    until("the jump", || alice.see(|a| a.pos() > 299.0)).await;
    drift(&[alice, bob], "after a jump").await;

    // Bob's line dries up: Alice stands until his picture moves again.
    alice.heard();
    bob.heard();
    bob.ctl.send(Ctl::Dry(4.5)).unwrap();
    until("alice waits", || !alice.runs()).await;
    drift(&[alice, bob], "after a slow line").await;
    let heard = alice.heard();
    assert!(heard.contains(&"= Waiting".into()), "{heard:?}");

    // The episode ends: both apps ask for the next one at the same moment, and it loads once.
    alice.heard();
    bob.heard();
    alice.title(w.ep2);
    bob.title(w.ep2);
    until("the next episode", || {
        [alice, bob]
            .iter()
            .all(|p| p.see(|a| a.title == w.ep2.to_string()) && p.runs())
    })
    .await;
    drift(&[alice, bob], "after the next episode").await;
    for p in [alice, bob] {
        let heard = p.heard();
        let loads = heard.iter().filter(|l| *l == "load").count();
        assert_eq!(loads, 1, "{heard:?}");
    }

    // Bob goes: Alice hears it and watches on.
    bob.ask("SyncPlay/Leave", Value::Null);
    until("bob is out", || bob.see(|a| a.group.is_none())).await;
    until("alice knows", || alice.see(|a| a.people == ["alice"])).await;
    assert!(alice.runs());
    alice.ask("SyncPlay/Leave", Value::Null);
    until("the group is gone", || w.core.syncplay_summary().is_empty()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn who_loses_the_connection_comes_back_without_stopping_the_others() {
    let (w, house, people) = evening().await;
    let (alice, bob, carol) = (&people[0], &people[1], &people[2]);
    together(&house, &people, w.ep1).await;
    drift(&[alice, bob, carol], "of three").await;
    for p in &people {
        p.heard();
    }

    // A short loss.
    carol.ctl.send(Ctl::Cut).unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    carol.ctl.send(Ctl::Back).unwrap();
    until("carol is back", || {
        carol.see(|a| a.log.contains(&"joined".into()))
    })
    .await;
    drift(&[alice, bob, carol], "after a lost connection").await;
    for p in [alice, bob] {
        let heard = p.heard();
        assert!(heard.is_empty(), "the others notice nothing: {heard:?}");
        assert_eq!(p.see(|a| a.people.len()), 3);
    }

    // Meanwhile the others are an episode further, and nobody waits for the one who is away.
    carol.ctl.send(Ctl::Cut).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    alice.title(w.ep2);
    until("the two go on", || {
        [alice, bob]
            .iter()
            .all(|p| p.see(|a| a.title == w.ep2.to_string()) && p.runs())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    alice.heard();
    bob.heard();
    carol.heard();
    carol.ctl.send(Ctl::Back).unwrap();
    until("carol loads it", || {
        carol.see(|a| a.title == w.ep2.to_string())
    })
    .await;
    drift(&[alice, bob, carol], "after an episode away").await;
    let heard = alice.heard();
    assert!(heard.is_empty(), "the others notice nothing: {heard:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_restart_the_group_ends_cleanly_and_a_new_one_works() {
    let (w, house, people) = evening().await;
    let people = &people[..2];
    together(&house, people, w.ep1).await;
    for p in people {
        p.ctl.send(Ctl::Cut).unwrap();
    }
    // The same accounts on a new engine.
    let clock = Arc::clone(&w.clock);
    let core = engine_core::Core::with_clock(
        engine_core::Repos::from_one(w.repos.clone()),
        engine_core::CoreConfig {
            server_id: engine_domain::Id::from_bytes([0xab; 16]),
            server_name: "Test Engine".into(),
            quick_connect_enabled: true,
        },
        Box::new(move || clock.load(Ordering::SeqCst)),
    );
    let app = engine_api_jellyfin::router(core.clone());
    *house.addr.lock().unwrap() = serve(app.clone()).await;
    *house.app.lock().unwrap() = app;
    for p in people {
        p.ctl.send(Ctl::Back).unwrap();
    }
    for p in people {
        until("the old group is gone", || {
            p.see(|a| a.group.is_none() && a.log.contains(&"GroupDoesNotExist".into()))
        })
        .await;
    }
    assert!(core.syncplay_summary().is_empty());
    together(&house, people, w.ep1).await;
    drift(&[&people[0], &people[1]], "after a restart").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_hears_of_a_title_out_of_reach() {
    let (w, house, people) = evening().await;
    let (alice, bob) = (&people[0], &people[1]);
    // Bob may see everything but titles for grown-ups; the tag stands at the series only.
    let limit = |access: SyncPlayAccess, tag: &str| Policy {
        blocked_tags: vec![tag.into()],
        sync_play_access: access,
        ..Policy::default()
    };
    let all = SyncPlayAccess::CreateAndJoinGroups;
    w.repos.set_tags(w.series, &["grown-ups"]);
    UserRepo::set_policy(&w.repos, w.bob, limit(all, "grown-ups")).unwrap();
    alice.ask("SyncPlay/New", json!({"GroupName": "Spät"}));
    alice.title(w.ep1);
    until("alice watches", || alice.runs()).await;
    let gid = alice.see(|a| a.group.clone()).unwrap();
    let (st, list) = house.call(&bob.token, "SyncPlay/List", None).await;
    assert_eq!((st, list), (StatusCode::OK, json!([])));
    bob.ask("SyncPlay/Join", json!({"GroupId": gid}));
    until("refused", || {
        bob.see(|a| a.log.contains(&"no access".into()))
    })
    .await;
    let heard = bob.heard();
    assert!(
        !heard.iter().any(|l| l == "joined" || l == "load"),
        "{heard:?}"
    );

    // A film for both; then somebody wants the series: who asks hears why not, Bob hears nothing.
    alice.title(w.movie);
    until("the film", || {
        alice.see(|a| a.title == w.movie.to_string()) && alice.runs()
    })
    .await;
    bob.ask("SyncPlay/Join", json!({"GroupId": gid}));
    until("both watch", || bob.runs() && alice.runs()).await;
    alice.heard();
    bob.heard();
    alice.title(w.ep1);
    until("refused", || {
        alice.see(|a| a.log.contains(&"no access".into()))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(bob.heard().is_empty());
    assert!(alice.runs() && bob.runs(), "the film goes on");

    // The right is taken away while Bob watches: he is out at once.
    let user = UserRepo::get(&w.repos, w.alice).unwrap().unwrap();
    let boss = Policy {
        is_administrator: true,
        ..user.policy
    };
    UserRepo::set_policy(&w.repos, w.alice, boss).unwrap();
    let body = json!({"SyncPlayAccess": "None"});
    let path = format!("Users/{}/Policy", w.bob);
    let r = w
        .send(
            get(&format!("/{path}"))
                .method(axum::http::Method::POST)
                .token(&alice.token)
                .json(body),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    until("bob is out", || alice.see(|a| a.people == ["alice"])).await;
    let (st, _) = house.call(&bob.token, "SyncPlay/List", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_time_is_exact_for_an_app_with_a_wrong_clock() {
    let (w, house, people) = evening().await;
    together(&house, &people, w.ep1).await;
    until("three measurements", || {
        people.iter().all(|p| p.see(|a| a.measured >= 3))
    })
    .await;
    for p in &people {
        let wrong = p.see(|a| a.offset() + a.skew);
        println!("clock: {:.1} ms off", wrong * 1000.0);
        assert!(wrong.abs() < 0.02, "{wrong}");
    }
}

/// On a clock that stands still unless the test moves it.
#[tokio::test]
async fn an_abandoned_group_goes_and_with_it_the_work() {
    let w = common::world();
    assert!(!w.core.syncplay_needs_ticks(), "nobody, nothing to do");
    let (a, b) = (w.login("alice").await, w.login("bob").await);
    let house = House {
        app: Arc::new(Mutex::new(w.app.clone())),
        addr: Arc::new(Mutex::new(serve(w.app.clone()).await)),
    };
    let (wa, mut wb) = (connect(&house, &a).await, connect(&house, &b).await);
    let (st, g) = house
        .call(&a, "SyncPlay/New", Some(json!({"GroupName": "Abend"})))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !w.core.syncplay_needs_ticks(),
        "the clock of the groups runs"
    );
    let gid = json!({"GroupId": g["GroupId"]});
    house.call(&b, "SyncPlay/Join", Some(gid)).await;
    assert_eq!(w.core.syncplay_summary()[0].2, 2);

    // Alice is away: her seat stays for a minute and a half, then Bob hears that she left.
    drop(wa);
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.clock.fetch_add(85_000, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(w.core.syncplay_summary()[0].2, 2);
    w.clock.fetch_add(10_000, Ordering::SeqCst);
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), wb.next());
        if let Message::Text(t) = m.await.expect("in time").unwrap().unwrap()
            && t.contains("UserLeft")
        {
            break;
        }
    }
    assert_eq!(w.core.syncplay_summary()[0].3, Kind::Idle);

    // Bob too: the group is gone, and its clock stands.
    drop(wb);
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.clock.fetch_add(95_000, Ordering::SeqCst);
    until("gone", || w.core.syncplay_summary().is_empty()).await;
    assert!(!w.core.syncplay_tick(), "nothing left to do");
    assert!(!w.core.syncplay_needs_ticks());
}
