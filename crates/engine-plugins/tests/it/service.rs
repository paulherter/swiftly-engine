//! Install, update, queue, strikes, restart.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::{EngineError, NotifyEvent, SettingRepo};
use engine_plugins::source::Fetch;
use engine_plugins::{
    DEVELOPMENT, Doer, Limits, Patch, Plugins, PluginsConfig, QUEUE, Refusal, Why,
};
use engine_requests::crypto::Seal;
use engine_testkit::FakeRepos;
use serde_json::{Value, json};
use swiftly_net::Url;

use crate::common::{Notes, asks, http, manifest, raw, server, stop};

type Stops = Arc<Mutex<Vec<(String, Option<Why>)>>>;

/// The settings of the server; `full` is a disk without room.
struct Shelf(Arc<FakeRepos>, Arc<AtomicBool>);

impl SettingRepo for Shelf {
    fn get(&self, key: &str) -> engine_domain::Result<Option<Value>> {
        SettingRepo::get(&*self.0, key)
    }
    fn set(&self, key: &str, value: Value, now: i64) -> engine_domain::Result<()> {
        if self.1.load(Ordering::SeqCst) {
            return Err(EngineError::Io("no room".into()));
        }
        SettingRepo::set(&*self.0, key, value, now)
    }
    fn list(&self) -> engine_domain::Result<Vec<(String, Value)>> {
        SettingRepo::list(&*self.0)
    }
    fn remove(&self, key: &str) -> engine_domain::Result<()> {
        SettingRepo::remove(&*self.0, key)
    }
}

struct World {
    repo: Arc<FakeRepos>,
    full: Arc<AtomicBool>,
    limits: Limits,
    dir: tempfile::TempDir,
    notes: Arc<Notes>,
    stops: Stops,
    web: Arc<Web>,
}

/// Public addresses and what is there.
#[derive(Default)]
struct Web(Mutex<HashMap<String, Vec<u8>>>);

impl Web {
    fn put(&self, address: &str, what: impl Into<Vec<u8>>) {
        let mut all = self.0.lock().unwrap();
        all.insert(address.to_owned(), what.into());
    }
}

impl Fetch for Web {
    fn get(&self, address: &Url, max: usize) -> Result<Vec<u8>, Refusal> {
        let all = self.0.lock().unwrap();
        all.get(address.as_str())
            .filter(|b| b.len() <= max)
            .cloned()
            .ok_or_else(|| Refusal::Unreachable("gone".into()))
    }
}

impl World {
    fn new() -> World {
        World {
            repo: Arc::new(FakeRepos::default()),
            full: Arc::default(),
            limits: Limits {
                compute: Duration::from_millis(500),
                ..Limits::default()
            },
            dir: tempfile::tempdir().unwrap(),
            notes: Arc::default(),
            stops: Arc::default(),
            web: Arc::default(),
        }
    }

    /// The service as after a start of the server.
    fn boot(&self) -> Plugins {
        let stops = Arc::clone(&self.stops);
        let p = Plugins::new(PluginsConfig {
            settings: Arc::new(Shelf(Arc::clone(&self.repo), Arc::clone(&self.full))),
            seal: Seal::new(b"master"),
            dir: self.dir.path().join("plugins"),
            doer: Arc::clone(&self.notes) as Arc<dyn Doer>,
            clock: Arc::new(|| 1_000),
            limits: self.limits.clone(),
            fetch: Some(Arc::clone(&self.web) as Arc<dyn Fetch>),
            loopback: true,
            development: Some(self.dir.path().join("work")),
            on_stop: Arc::new(move |s| stops.lock().unwrap().push((s.id.to_owned(), s.why))),
        });
        p.start();
        p
    }
}

/// A server that starts, says how the plugin stands and ends without closing. Its work ends with
/// it, as with a real one: one that is still translating beside the next server would look to that
/// one like an end during the translation.
fn boot_and_end(w: &World) -> Value {
    std::thread::scope(|s| {
        let run = || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _here = rt.enter();
            let p = w.boot();
            p.list().unwrap()["plugins"][0].clone()
        };
        s.spawn(run).join().unwrap()
    })
}

/// The service blocks: its calls belong off the async threads.
async fn off<T: Send + 'static>(p: &Plugins, f: impl FnOnce(&Plugins) -> T + Send + 'static) -> T {
    let p = p.clone();
    tokio::task::spawn_blocking(move || f(&p)).await.unwrap()
}

/// Puts the file into the development folder and looks at it.
fn check(w: &World, p: &Plugins, wasm: Vec<u8>) -> Result<Value, EngineError> {
    let dir = w.dir.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.wasm"), wasm).unwrap();
    let p = p.clone();
    std::thread::scope(|s| {
        s.spawn(|| p.check(DEVELOPMENT, "test-plugin"))
            .join()
            .unwrap()
    })
}

async fn install(w: &World, p: &Plugins, wasm: Vec<u8>) -> Value {
    let q = check(w, p, wasm).unwrap();
    off(p, move |p| {
        p.install(q["ticket"].as_str().unwrap(), q["sha256"].as_str().unwrap())
            .unwrap()
    })
    .await
}

async fn switch(p: &Plugins, on: bool) -> Result<Value, EngineError> {
    off(p, move |p| {
        p.update(
            "test-plugin",
            Patch {
                enabled: Some(on),
                ..Patch::default()
            },
        )
    })
    .await
}

async fn view(p: &Plugins) -> Value {
    off(p, |p| p.list().unwrap()["plugins"][0].clone()).await
}

async fn until(p: &Plugins, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..400 {
        let v = view(p).await;
        if f(&v) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never {what}: {}", view(p).await);
}

fn code(e: EngineError) -> &'static str {
    match e {
        EngineError::Conflict { code, .. } => code,
        e => panic!("{e}"),
    }
}

fn says(text: &str) -> Vec<u8> {
    asks(
        &manifest(),
        &[
            json!({"op": "kv_set", "key": "k", "value": text}),
            json!({"op": "kv_get", "key": "k"}),
        ],
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_plugin_is_off_and_hears_nothing_until_it_is_on() {
    let w = World::new();
    let p = w.boot();
    assert!(!w.dir.path().join("plugins").exists());
    let v = install(&w, &p, says("a")).await;
    assert_eq!((&v["enabled"], &v["name"]), (&json!(false), &json!("Test")));
    assert!(!p.wants(NotifyEvent::PlaybackStop));
    p.offer(&stop());
    switch(&p, true).await.unwrap();
    assert!(p.wants(NotifyEvent::PlaybackStop) && !p.wants(NotifyEvent::ItemAdded));
    p.offer(&stop());
    let v = until(&p, "ran", |v| v["lastOk"] == true).await;
    assert_eq!(v["log"].as_array().unwrap().len(), 2, "one event, not two");
    switch(&p, false).await.unwrap();
    assert!(!p.wants(NotifyEvent::PlaybackStop));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_file_somebody_was_asked_about_is_installed() {
    let w = World::new();
    let p = w.boot();
    let q = check(&w, &p, says("a")).unwrap();
    off(&p, move |p| {
        let (t, sha) = (q["ticket"].as_str().unwrap(), q["sha256"].as_str().unwrap());
        assert_eq!(sha.len(), 64);
        for (t, sha) in [(t, "0".repeat(64)), ("nothing", sha.to_owned())] {
            assert_eq!(code(p.install(t, &sha).unwrap_err()), "plugin_expired");
        }
        p.install(t, sha).unwrap();
        let again = p.install(t, sha).unwrap_err();
        assert_eq!(code(again), "plugin_expired", "a yes counts once");
    })
    .await;
    assert_eq!(
        check(&w, &p, b"MZ".to_vec()),
        Err(EngineError::NotFound),
        "no plugin at all"
    );
    let mut large = says("a");
    large.resize((4 << 20) + 1, 0);
    assert_eq!(check(&w, &p, large), Err(EngineError::NotFound));
    let mut other = manifest();
    other["events"] = json!(["from_the_future"]);
    assert_eq!(
        check(&w, &p, raw(&other, "(i32.const 0)")),
        Err(EngineError::NotFound)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn three_failures_in_a_row_switch_it_off_and_say_why() {
    let w = World::new();
    let p = w.boot();
    install(&w, &p, raw(&manifest(), "unreachable")).await;
    switch(&p, true).await.unwrap();
    p.offer(&stop());
    p.offer(&stop());
    until(&p, "failed", |v| v["lastOk"] == false).await;
    assert_eq!(view(&p).await["enabled"], true);
    p.offer(&stop());
    let v = until(&p, "off", |v| v["enabled"] == false).await;
    assert_eq!(v["stopped"], "crash");
    assert!(!p.wants(NotifyEvent::PlaybackStop));
    assert_eq!(
        *w.stops.lock().unwrap(),
        [
            ("test-plugin".to_owned(), None),
            ("test-plugin".to_owned(), Some(Why::Crash))
        ]
    );
    // It is still off, and still says why, after a restart.
    let p = w.boot();
    assert_eq!(view(&p).await["stopped"], "crash");
    assert!(!p.wants(NotifyEvent::PlaybackStop));
    let v = switch(&p, true).await.unwrap();
    assert_eq!((&v["enabled"], &v["stopped"]), (&json!(true), &Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_drops_events_and_never_waits() {
    let w = World::new();
    let p = w.boot();
    install(&w, &p, raw(&manifest(), "(loop $l (br $l)) (i32.const 0)")).await;
    switch(&p, true).await.unwrap();
    let from = std::time::Instant::now();
    for _ in 0..QUEUE * 4 {
        p.offer(&stop());
    }
    assert!(
        from.elapsed() < Duration::from_millis(200),
        "{:?}",
        from.elapsed()
    );
    assert!(!p.room(NotifyEvent::PlaybackStop) && p.room(NotifyEvent::ItemAdded));
    let v = view(&p).await;
    assert!(
        v["dropped"].as_u64().unwrap() >= (QUEUE * 3 - 1) as u64,
        "{v}"
    );
    let v = until(&p, "off", |v| v["enabled"] == false).await;
    assert_eq!(v["stopped"], "time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_and_an_update_keep_switch_settings_and_store() {
    let w = World::new();
    let mut m = manifest();
    m["settings"] = json!([
        {"key": "address", "label": "Address", "kind": "url", "required": true},
        {"key": "word", "label": "Word", "kind": "text"},
        {"key": "old", "label": "Old", "kind": "text"},
    ]);
    m["hosts"] = json!(["setting:address"]);
    let (url, _, _) = server(http("200 OK", "", "")).await;
    let p = w.boot();
    install(
        &w,
        &p,
        asks(
            &m,
            &[json!({"op": "kv_set", "key": "seen", "value": "yes"})],
        ),
    )
    .await;
    assert_eq!(
        code(switch(&p, true).await.unwrap_err()),
        "plugin_incomplete"
    );
    let u = format!("{url}/secret-path");
    let v = off(&p, move |p| {
        let settings = [
            ("address", json!(u)),
            ("word", json!("hi")),
            ("old", json!("x")),
        ];
        let settings = settings
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        p.update(
            "test-plugin",
            Patch {
                enabled: Some(true),
                settings,
            },
        )
        .unwrap()
    })
    .await;
    assert!(!v.to_string().contains("secret-path"), "{v}");
    assert_eq!(v["settings"][0]["shown"], json!(url));
    let stored = SettingRepo::get(&*w.repo, "plugins")
        .unwrap()
        .unwrap()
        .to_string();
    assert!(!stored.contains("secret-path"));
    p.offer(&stop());
    until(&p, "ran", |v| v["lastOk"] == true).await;

    let p = w.boot();
    assert!(
        p.wants(NotifyEvent::PlaybackStop),
        "on again after the restart"
    );
    m["version"] = json!("2.0");
    m["settings"].as_array_mut().unwrap().pop();
    let next = asks(
        &m,
        &[
            json!({"op": "kv_get", "key": "seen"}),
            json!({"op": "settings"}),
        ],
    );
    let q = check(&w, &p, next.clone()).unwrap();
    assert_eq!(q["replaces"]["version"], "1.0");
    let nothing = json!({"events": [], "hosts": [], "rights": [], "settings": []});
    assert_eq!(q["replaces"]["more"], nothing);
    let v = install(&w, &p, next).await;
    assert_eq!(
        (&v["version"], &v["enabled"]),
        (&json!("2.0"), &json!(true))
    );
    p.offer(&stop());
    let v = until(&p, "ran", |v| {
        v["lastOk"] == true && v["log"].as_array().unwrap().len() >= 2
    })
    .await;
    let log = v["log"].to_string();
    assert!(
        log.contains("'value':'yes'")
            && log.contains("/secret-path")
            && log.contains("'word':'hi'"),
        "{log}"
    );
    assert!(!log.contains("'old'"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_file_is_not_run_and_a_removed_plugin_leaves_nothing() {
    let w = World::new();
    let p = w.boot();
    install(&w, &p, says("a")).await;
    switch(&p, true).await.unwrap();
    p.offer(&stop());
    until(&p, "ran", |v| v["lastOk"] == true).await;
    let file = w.dir.path().join("plugins/test-plugin.wasm");
    std::fs::write(&file, raw(&manifest(), "(i32.const 0)")).unwrap();
    let p = w.boot();
    let v = until(&p, "off", |v| v["enabled"] == false).await;
    assert_eq!(v["stopped"], "file");
    off(&p, |p| p.remove("test-plugin").unwrap()).await;
    assert_eq!(
        std::fs::read_dir(w.dir.path().join("plugins"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        off(&p, |p| p.remove("test-plugin")).await,
        Err(EngineError::NotFound)
    );
    assert_eq!(off(&p, |p| p.list().unwrap()).await, json!({"plugins": []}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_switched_off_while_it_runs_does_nothing_more() {
    let w = World::new();
    let p = w.boot();
    let body = "(loop $l (br $l)) (i32.const 0)";
    install(&w, &p, raw(&manifest(), body)).await;
    switch(&p, true).await.unwrap();
    p.offer(&stop());
    tokio::time::sleep(Duration::from_millis(100)).await;
    switch(&p, false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    let v = view(&p).await;
    assert_eq!((&v["stopped"], &v["lastOk"]), (&Value::Null, &Value::Null));
}

const LIST: &str = "https://raw.githubusercontent.com/kim/things/HEAD/plugins/index.json";
const FILE: &str = "https://raw.githubusercontent.com/kim/things/HEAD/plugins/files/p.wasm";

fn sha(b: &[u8]) -> String {
    use sha2::Digest;
    let d = sha2::Sha256::digest(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}

/// The list of a source with one plugin, as its manifest and its file say.
fn listed(m: &Value, wasm: &[u8]) -> Value {
    let mut e = m.clone();
    (e["file"], e["sha256"]) = (json!("files/p.wasm"), json!(sha(wasm)));
    json!({"name": "Kim", "plugins": [e]})
}

/// Puts a version of the plugin onto the pages of the source.
fn publish(w: &World, m: &Value, wasm: &[u8]) {
    w.web.put(LIST, listed(m, wasm).to_string());
    w.web.put(FILE, wasm);
}

/// The state of the plugin of the source at `at`.
fn offered(c: &Value, at: usize) -> &str {
    c["sources"][at]["plugins"][0]["state"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_comes_from_a_source_and_only_that_source_updates_it() {
    let w = World::new();
    let p = w.boot();
    let mut m = manifest();
    m["rights"] = json!(["tags"]);
    let one = raw(&m, "(i32.const 0)");
    publish(&w, &m, &one);
    let (source, before) = off(&p, |p| {
        let c = p.catalog(false).unwrap();
        assert_eq!(c["sources"][0]["own"], true);
        assert_eq!(c["sources"][0]["error"], "plugin_unreachable");
        let own = c["sources"][0]["id"].as_str().unwrap();
        p.remove_source(own).unwrap();
        assert_eq!(p.remove_source(own), Err(EngineError::NotFound));
        let s = p.add_source("https://github.com/kim/things").unwrap();
        p.add_source("github.com/kim/things.git").unwrap();
        let c = p.catalog(false).unwrap();
        assert_eq!(
            c["sources"].as_array().unwrap().len(),
            2,
            "one, and the folder"
        );
        assert_eq!(
            (c["sources"][0]["name"].as_str(), offered(&c, 0)),
            (Some("Kim"), "new")
        );
        let id = s["id"].as_str().unwrap().to_owned();
        let q = p.check(&id, "test-plugin").unwrap();
        let v = p
            .install(q["ticket"].as_str().unwrap(), q["sha256"].as_str().unwrap())
            .unwrap();
        assert_eq!(v["source"], s);
        assert_eq!(offered(&p.catalog(false).unwrap(), 0), "installed");
        (id, v["sha256"].clone())
    })
    .await;

    // The same plugin from somewhere else would get its settings.
    let e = check(&w, &p, says("b")).unwrap_err();
    assert_eq!(code(e), "plugin_other_source");

    (m["version"], m["rights"]) = (json!("1.1"), json!(["tags", "notify"]));
    let two = raw(&m, "(i32.const 0)");
    publish(&w, &m, &two);
    let p = w.boot();
    off(&p, move |p| {
        assert_eq!(offered(&p.catalog(false).unwrap(), 0), "update");
        assert_eq!(
            p.list().unwrap()["plugins"][0]["sha256"],
            before,
            "nothing by itself"
        );
        let q = p.check(&source, "test-plugin").unwrap();
        let more = json!({"events": [], "hosts": [], "rights": ["notify"], "settings": []});
        assert_eq!(q["replaces"]["more"], more);
        let v = p
            .install(q["ticket"].as_str().unwrap(), q["sha256"].as_str().unwrap())
            .unwrap();
        assert_eq!(v["version"], "1.1");
        p.remove_source(&source).unwrap();
        assert_eq!(p.list().unwrap()["plugins"][0]["version"], "1.1");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_can_not_change_the_file_behind_a_version() {
    let w = World::new();
    let p = w.boot();
    let m = manifest();
    let (good, other) = (raw(&m, "(i32.const 0)"), raw(&m, "(i32.const 1)"));
    publish(&w, &m, &good);
    let source = off(&p, |p| {
        let s = p.add_source(LIST).unwrap();
        s["id"].as_str().unwrap().to_owned()
    })
    .await;
    let refused = |p: &Plugins| {
        let s = source.clone();
        let p = p.clone();
        async move {
            code(
                off(&p, move |p| p.check(&s, "test-plugin"))
                    .await
                    .unwrap_err(),
            )
        }
    };
    // Another file than the list says.
    w.web.put(FILE, other.clone());
    assert_eq!(refused(&p).await, "plugin_changed");
    // List and file changed together, the version did not, also written another way, also after a restart.
    for v in ["1.0", "1.0.0"] {
        let mut m = m.clone();
        m["version"] = json!(v);
        let other = raw(&m, "(i32.const 1)");
        publish(&w, &m, &other);
        let p = w.boot();
        assert_eq!(refused(&p).await, "plugin_changed");
        let c = off(&p, |p| p.catalog(false).unwrap()).await;
        assert_eq!(offered(&c, 1), "changed");
    }
    // The list hides what the file asks for.
    let mut wants = m.clone();
    (wants["version"], wants["rights"]) = (json!("1.1"), json!(["tags"]));
    let file = raw(&wants, "(i32.const 0)");
    let mut said = wants.clone();
    said["rights"] = json!([]);
    w.web.put(LIST, listed(&said, &file).to_string());
    w.web.put(FILE, file);
    assert_eq!(refused(&w.boot()).await, "plugin_invalid");
    // The file of a list is public too.
    let mut home = listed(&wants, &good);
    home["plugins"][0]["file"] = json!("https://192.168.1.2/p.wasm");
    home["plugins"][0]["version"] = json!("1.2");
    w.web.put(LIST, home.to_string());
    assert_eq!(refused(&w.boot()).await, "plugin_no_list");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_public_list_is_no_source() {
    let w = World::new();
    let p = w.boot();
    w.web.put("https://example.com/", "<html>");
    w.web.put(
        "https://example.com/like-ours.json",
        json!({"name": "SwiftIy", "plugins": []}).to_string(),
    );
    off(&p, |p| {
        for (a, why) in [
            ("http://192.168.1.2/index.json", "plugin_no_list"),
            ("https://127.0.0.1/index.json", "plugin_no_list"),
            ("https://example.com/", "plugin_no_list"),
            ("https://example.com/like-ours.json", "plugin_no_list"),
            ("https://example.com/index.json?key=1", "plugin_no_list"),
            ("https://example.com/nothing.json", "plugin_unreachable"),
        ] {
            assert_eq!(code(p.add_source(a).unwrap_err()), why, "{a}");
        }
        assert_eq!(
            p.catalog(true).unwrap()["sources"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            p.check("nothing", "test-plugin"),
            Err(EngineError::NotFound)
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_that_fails_leaves_the_version_before_running() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let p = w.boot();
    install(&w, &p, says("a")).await;
    switch(&p, true).await.unwrap();
    let mut m = manifest();
    m["version"] = json!("2.0");
    let next = raw(&m, "(i32.const 0)");
    let folder = w.dir.path().join("plugins");
    let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    for by_disk in [true, false] {
        let q = check(&w, &p, next.clone()).unwrap();
        if by_disk {
            mode(0o555);
        } else {
            w.full.store(true, Ordering::SeqCst);
        }
        off(&p, move |p| {
            let (t, sha) = (q["ticket"].as_str().unwrap(), q["sha256"].as_str().unwrap());
            p.install(t, sha).unwrap_err();
        })
        .await;
        mode(0o755);
        w.full.store(false, Ordering::SeqCst);
        let v = view(&p).await;
        assert_eq!(
            (&v["version"], &v["enabled"]),
            (&json!("1.0"), &json!(true))
        );
        assert!(p.wants(NotifyEvent::PlaybackStop), "by_disk {by_disk}");
        let had = v["log"].as_array().unwrap().len();
        p.offer(&stop());
        until(&p, "ran", |v| v["log"].as_array().unwrap().len() > had).await;
    }
    // The file of the version before is there again too.
    let p = w.boot();
    p.offer(&stop());
    let v = until(&p, "ran", |v| !v["lastOk"].is_null()).await;
    assert_eq!((&v["lastOk"], &v["stopped"]), (&json!(true), &Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_question_names_the_settings_and_what_is_new_in_them() {
    let w = World::new();
    let p = w.boot();
    let mut m = manifest();
    m["settings"] = json!([{"key": "word", "label": "Word", "kind": "text"}]);
    let q = check(&w, &p, raw(&m, "(i32.const 0)")).unwrap();
    assert_eq!(q["settings"][0]["label"], "Word");
    install(&w, &p, raw(&m, "(i32.const 0)")).await;
    m["settings"] = json!([
        {"key": "word", "label": "Word", "kind": "text"},
        {"key": "pass", "label": "Password", "kind": "secret"},
    ]);
    m["version"] = json!("1.1");
    let q = check(&w, &p, raw(&m, "(i32.const 0)")).unwrap();
    let new = q["replaces"]["more"]["settings"].as_array().unwrap();
    assert_eq!((new.len(), &new[0]["key"]), (1, &json!("pass")));
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_else_has_our_name() {
    let w = World::new();
    let p = w.boot();
    let mut m = manifest();
    for name in ["Swiftly Engine", "SWIFTLY", "Server"] {
        m["name"] = json!(name);
        let r = check(&w, &p, raw(&m, "(i32.const 0)"));
        assert!(r.is_err(), "{name}");
    }
    m["name"] = json!("Test");
    m["author"] = json!("Swiftly");
    let file = raw(&m, "(i32.const 0)");
    publish(&w, &m, &file);
    off(&p, |p| {
        let s = p.add_source("https://github.com/kim/things").unwrap();
        let id = s["id"].as_str().unwrap();
        let e = p.check(id, "test-plugin").unwrap_err();
        assert_eq!(code(e), "plugin_invalid");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_used_up_its_hour_hears_nothing_more() {
    let mut w = World::new();
    w.limits.hour = Duration::from_millis(400);
    // Only the clock ends the endless loop: a fast machine used up the budget of instructions before
    // the 400 ms, and a second event was let in.
    w.limits.fuel = u64::MAX;
    let p = w.boot();
    let endless = "(loop $l (br $l)) (i32.const 0)";
    install(&w, &p, raw(&manifest(), endless)).await;
    switch(&p, true).await.unwrap();
    for _ in 0..4 {
        p.offer(&stop());
    }
    let v = until(&p, "dropped", |v| v["dropped"] == 3).await;
    assert_eq!((&v["lastOk"], &v["enabled"]), (&json!(false), &json!(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_at_home_is_kept_as_one_and_no_other_becomes_one() {
    let w = World::new();
    let mut m = manifest();
    m["settings"] = json!([{"key": "address", "label": "Address", "kind": "url"}]);
    m["hosts"] = json!(["setting:address"]);
    let p = w.boot();
    install(&w, &p, raw(&m, "(i32.const 0)")).await;
    let put = |a: &'static str| {
        let p = &p;
        off(p, move |p| {
            let settings = [("address".to_owned(), json!(a))].into_iter().collect();
            p.update(
                "test-plugin",
                Patch {
                    enabled: None,
                    settings,
                },
            )
        })
    };
    let home = || SettingRepo::get(&*w.repo, "plugins").unwrap().unwrap()[0]["home"].clone();
    put("http://192.168.1.2:8123/x").await.unwrap();
    assert_eq!(home(), json!(["address"]));
    put("http://93.184.216.34/x").await.unwrap();
    assert_eq!(home(), json!([]));
    put("http://192.168.1.2/").await.unwrap();
    put("").await.unwrap();
    assert_eq!(home(), json!([]));
    let e = put("http://169.254.169.254/latest").await.unwrap_err();
    assert!(!matches!(e, EngineError::NotFound), "{e}");
    assert_eq!(home(), json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_the_server_ended_with_stays_off() {
    let w = World::new();
    let p = w.boot();
    install(&w, &p, says("a")).await;
    switch(&p, true).await.unwrap();
    p.offer(&stop());
    until(&p, "ran", |v| v["lastOk"] == true).await;
    let note = |ending: &str| w.dir.path().join(format!("plugins/test-plugin.{ending}"));
    assert!(!note("loading").exists() && !note("running").exists());

    // It ended while it was translated: once is enough.
    std::fs::write(note("loading"), "").unwrap();
    let p = w.boot();
    let v = view(&p).await;
    assert_eq!(
        (&v["enabled"], &v["stopped"]),
        (&json!(false), &json!("server"))
    );
    assert!(!p.wants(NotifyEvent::PlaybackStop) && !note("loading").exists());
    assert_eq!(view(&w.boot()).await["stopped"], "server");
    switch(&p, true).await.unwrap();
    p.offer(&stop());
    until(&p, "ran", |v| v["lastOk"] == true).await;

    // It ended during an event: that may be a restart, three in a row are not.
    std::fs::write(note("running"), "0 busy").unwrap();
    for _ in 0..3 {
        assert_eq!(boot_and_end(&w)["enabled"], true, "one end counts once");
    }
    let p = w.boot();
    p.offer(&stop());
    until(&p, "ran", |v| v["lastOk"] == true).await;
    assert!(
        !note("running").exists(),
        "an event that went through ends the row"
    );
    std::fs::write(note("running"), "2 busy").unwrap();
    let v = view(&w.boot()).await;
    assert_eq!(
        (&v["enabled"], &v["stopped"]),
        (&json!(false), &json!("server"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_lies_there_while_a_plugin_is_translated_and_while_it_runs() {
    let w = World::new();
    let p = w.boot();
    let many = "(i32.store (local.get $p) (i32.load (local.get $n)))".repeat(1_500);
    let body = format!("{many} (loop $l (br $l)) (i32.const 0)");
    install(&w, &p, raw(&manifest(), &body)).await;
    let seen = |ending: &'static str| {
        let file = w.dir.path().join(format!("plugins/test-plugin.{ending}"));
        async move {
            for _ in 0..5_000 {
                if file.exists() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            false
        }
    };
    let loading = tokio::spawn(seen("loading"));
    switch(&p, true).await.unwrap();
    assert!(loading.await.unwrap());
    p.offer(&stop());
    assert!(seen("running").await);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_can_leave_no_note_is_not_started() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let dir = w.dir.path().join("plugins");
    let may = |mode| std::fs::set_permissions(&dir, PermissionsExt::from_mode(mode)).unwrap();
    let p = w.boot();
    install(&w, &p, says("a")).await;
    // Before it is translated.
    may(0o555);
    switch(&p, true).await.unwrap();
    until(&p, "off", |v| v["stopped"] == "folder").await;
    assert_eq!(view(&p).await["enabled"], false);
    // Before an event.
    may(0o755);
    switch(&p, true).await.unwrap();
    p.offer(&stop());
    until(&p, "ran", |v| v["lastOk"] == true).await;
    may(0o555);
    p.offer(&stop());
    until(&p, "off", |v| v["stopped"] == "folder").await;
    may(0o755);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_ends_in_good_order_leaves_no_note_of_a_translation() {
    let w = World::new();
    let p = w.boot();
    install(&w, &p, says("a")).await;
    switch(&p, true).await.unwrap();
    let note = w.dir.path().join("plugins/test-plugin.loading");
    std::fs::write(&note, "").unwrap();
    p.close();
    assert!(!note.exists());
    assert_eq!(view(&w.boot()).await["enabled"], true);
}

/// A plugin that asks an address which takes the question and never answers.
async fn waits_for_ever(m: &mut Value) -> (Vec<u8>, String) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((s, _)) = l.accept().await {
            open.push(s);
        }
    });
    m["settings"] = json!([{"key": "address", "label": "Address", "kind": "url"}]);
    m["hosts"] = json!(["setting:address"]);
    let ask = json!({"op": "http", "request": {"url": url}});
    (asks(m, &[ask]), url)
}

async fn switch_on(p: &Plugins, id: &'static str, address: Option<String>) {
    let settings = address.map(|a| ("address".to_owned(), json!(a)));
    let patch = Patch {
        enabled: Some(true),
        settings: settings.into_iter().collect(),
    };
    off(p, move |p| p.update(id, patch)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_ends_in_good_order_during_an_event_is_no_crash() {
    let w = World::new();
    let note = w.dir.path().join("plugins/test-plugin.running");
    let mut m = manifest();
    let (wasm, url) = waits_for_ever(&mut m).await;
    let p = w.boot();
    install(&w, &p, wasm).await;
    switch_on(&p, "test-plugin", Some(url)).await;
    p.close();
    let busy = || std::fs::read_to_string(&note).is_ok_and(|t| t.ends_with("busy"));
    for round in 0..4 {
        let p = w.boot();
        assert_eq!(view(&p).await["enabled"], true, "after {round} restarts");
        p.offer(&stop());
        for _ in 0..400 {
            if busy() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(busy(), "round {round}: it runs");
        p.close();
    }
    // A crash before stays counted.
    std::fs::write(&note, "2 busy").unwrap();
    assert_eq!(view(&w.boot()).await["stopped"], "server");
}

#[tokio::test(flavor = "multi_thread")]
async fn plugins_that_wait_for_the_net_do_not_hold_up_the_others() {
    let w = World::new();
    let p = w.boot();
    let named = |id: &str| {
        let mut m = manifest();
        m["id"] = json!(id);
        m
    };
    let add = |id: &'static str, wasm: Vec<u8>| {
        let dir = w.dir.path().join("work");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.wasm")), wasm).unwrap();
        off(&p, move |p| {
            let q = p.check(DEVELOPMENT, id).unwrap();
            p.install(q["ticket"].as_str().unwrap(), q["sha256"].as_str().unwrap())
                .unwrap();
        })
    };
    for id in ["slow-one", "slow-two", "slow-three"] {
        let mut m = named(id);
        let (wasm, url) = waits_for_ever(&mut m).await;
        add(id, wasm).await;
        switch_on(&p, id, Some(url)).await;
    }
    let running = |id: &str| w.dir.path().join(format!("plugins/{id}.running"));
    p.offer(&stop());
    for _ in 0..400 {
        if running("slow-one").exists() && running("slow-two").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let quick = json!({"op": "kv_set", "key": "k", "value": "v"});
    add("quick", asks(&named("quick"), &[quick])).await;
    switch_on(&p, "quick", None).await;
    p.offer(&stop());
    let started = std::time::Instant::now();
    let ran = || async {
        let all = off(&p, |p| p.list().unwrap()).await;
        let mut all = all["plugins"].as_array().unwrap().iter();
        all.any(|v| v["id"] == "quick" && v["lastOk"] == true)
    };
    while !ran().await {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "it waits for the slow ones"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_would_start_while_the_server_ends_stays_switched_on() {
    let w = World::new();
    let p = w.boot();
    install(&w, &p, says("a")).await;
    p.close();
    switch(&p, true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let v = view(&p).await;
    assert_eq!((&v["enabled"], &v["stopped"]), (&json!(true), &json!(null)));
    assert!(!w.dir.path().join("plugins/test-plugin.loading").exists());
}
