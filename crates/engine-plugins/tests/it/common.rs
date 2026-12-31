//! Small plugins written by hand, a server that counts, and a doer that remembers.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::{Id, NotifyEvent};
use engine_plugins::host::{Job, Kv, Report, Runtime};
use engine_plugins::net::Allowed;
use engine_plugins::{Action, Doer, Happened, Limits, Manifest};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn leb(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        out.push(if n == 0 { b } else { b | 0x80 });
        if n == 0 {
            return;
        }
    }
}

/// Puts the manifest into its section behind the code.
pub fn with_manifest(mut wasm: Vec<u8>, manifest: &Value) -> Vec<u8> {
    let name = b"swiftly.manifest";
    let mut body = Vec::new();
    leb(name.len(), &mut body);
    body.extend_from_slice(name);
    body.extend_from_slice(manifest.to_string().as_bytes());
    wasm.push(0);
    leb(body.len(), &mut wasm);
    wasm.extend(body);
    wasm
}

pub fn manifest() -> Value {
    json!({
        "api": 1, "id": "test-plugin", "name": "Test", "version": "1.0", "author": "Somebody",
        "about": "Does one thing.",
        "events": ["playback_stop"],
    })
}

/// `on_event` is `body`; `$call`, `$take` and one page of memory are there.
pub fn raw(manifest: &Value, body: &str) -> Vec<u8> {
    module(manifest, "", 1, body)
}

pub fn module(manifest: &Value, more: &str, pages: u32, body: &str) -> Vec<u8> {
    let wat = format!(
        r#"(module
            (import "swiftly" "call" (func $call (param i32 i32) (result i32)))
            (import "swiftly" "take" (func $take (param i32 i32) (result i32)))
            (memory (export "memory") {pages})
            {more}
            (func (export "alloc") (param i32) (result i32) (i32.const 1024))
            (func (export "on_event") (param $p i32) (param $n i32) (result i32) {body}))"#
    );
    with_manifest(wat::parse_str(wat).unwrap(), manifest)
}

/// Sends every request and writes each answer to the log (`"` becomes `'`, 400 bytes at most).
pub fn asks(manifest: &Value, ops: &[Value]) -> Vec<u8> {
    const AT: usize = 100_000;
    let quote = |s: &str| s.bytes().map(|b| format!("\\{b:02x}")).collect::<String>();
    let head = r#"{"op":"log","level":"info","text":""#;
    let mut data = format!("(data (i32.const 60000) \"{}\")", quote(head));
    let (mut at, mut body) = (AT, String::new());
    for op in ops {
        let text = op.to_string();
        data += &format!("(data (i32.const {at}) \"{}\")", quote(&text));
        body += &format!(
            "(call $say (call $call (i32.const {at}) (i32.const {})))",
            text.len()
        );
        at += text.len();
    }
    let h = head.len();
    let say = format!(
        r#"(func $say (param $n i32) (local $i i32) (local $b i32)
            (if (i32.gt_u (local.get $n) (i32.const 400)) (then (local.set $n (i32.const 400))))
            (drop (call $take (i32.const {start}) (local.get $n)))
            (block $end (loop $l
                (br_if $end (i32.ge_u (local.get $i) (local.get $n)))
                (local.set $b (i32.load8_u (i32.add (i32.const {start}) (local.get $i))))
                (if (i32.or (i32.eq (local.get $b) (i32.const 34)) (i32.eq (local.get $b) (i32.const 92)))
                    (then (i32.store8 (i32.add (i32.const {start}) (local.get $i)) (i32.const 39))))
                (local.set $i (i32.add (local.get $i) (i32.const 1)))
                (br $l)))
            (i32.store8 (i32.add (i32.const {start}) (local.get $n)) (i32.const 34))
            (i32.store8 (i32.add (i32.const {next}) (local.get $n)) (i32.const 125))
            (drop (call $call (i32.const 60000) (i32.add (i32.const {len}) (local.get $n)))))"#,
        start = 60000 + h,
        next = 60001 + h,
        len = h + 2,
    );
    module(manifest, &(data + &say), 40, &(body + "(i32.const 0)"))
}

/// Whose, which title, what.
type Done = (Option<Id>, Option<Id>, Action);

#[derive(Default)]
pub struct Notes(pub Mutex<Vec<Done>>);

impl Doer for Notes {
    fn act(&self, _: &Manifest, h: &Happened, a: &Action) -> Result<(), &'static str> {
        self.0.lock().unwrap().push((h.user, h.item, a.clone()));
        Ok(())
    }
}

pub fn stop() -> Happened {
    Happened {
        event: NotifyEvent::PlaybackStop,
        user: Some(Id::from_bytes([1; 16])),
        item: Some(Id::from_bytes([2; 16])),
        body: json!({"Event": "playback_stop", "ItemName": "Example Film"}),
    }
}

pub struct Ran {
    pub report: Report,
    pub notes: Arc<Notes>,
}

/// One event through the sandbox alone. `address` is the setting `address`.
pub async fn run(wasm: Vec<u8>, limits: Limits, address: Option<String>, kv: Kv) -> Ran {
    let rt = Arc::new(Runtime::new(true).unwrap());
    let m = Manifest::of(&wasm).unwrap();
    let module = rt.compile(&wasm).unwrap();
    let notes = Arc::new(Notes::default());
    let mut settings = std::collections::BTreeMap::new();
    if let Some(a) = &address {
        settings.insert("address".to_owned(), json!(a));
    }
    let job = Job {
        allowed: Arc::new(Allowed::new(&m, |_| Some((address.clone()?, true)))),
        manifest: Arc::new(m),
        happened: stop(),
        settings: Arc::new(settings),
        kv: Arc::new(kv),
        on: Arc::new(AtomicBool::new(true)),
    };
    let (rt2, doer) = (Arc::clone(&rt), Arc::clone(&notes) as Arc<dyn Doer>);
    let handle = tokio::runtime::Handle::current();
    let mut h = tokio::task::spawn_blocking(move || rt2.run(&module, job, limits, doer, handle));
    let report = loop {
        tokio::select! {
            r = &mut h => break r.unwrap(),
            () = tokio::time::sleep(Duration::from_millis(20)) => rt.tick(),
        }
    };
    Ran { report, notes }
}

pub fn lines(r: &Report) -> Vec<String> {
    r.log.iter().map(|(_, t)| t.clone()).collect()
}

/// Answers every request with `answer` and counts them; the requests are kept.
pub async fn server(answer: Vec<u8>) -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (n, seen) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(Mutex::new(Vec::new())),
    );
    let (n2, seen2) = (Arc::clone(&n), Arc::clone(&seen));
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let (n, seen, answer) = (Arc::clone(&n2), Arc::clone(&seen2), answer.clone());
            tokio::spawn(async move {
                let mut b = vec![0u8; 65536];
                let mut got = 0;
                // Head and body may come in two pieces.
                while let Ok(Ok(k)) =
                    tokio::time::timeout(Duration::from_millis(100), s.read(&mut b[got..])).await
                {
                    got += k;
                    if k == 0 {
                        break;
                    }
                }
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&b[..got]).into_owned());
                n.fetch_add(1, Ordering::SeqCst);
                let _ = s.write_all(&answer).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (url, n, seen)
}

pub fn http(status: &str, head: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{head}\r\n{body}",
        body.len()
    )
    .into_bytes()
}
