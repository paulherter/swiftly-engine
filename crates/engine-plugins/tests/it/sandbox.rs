//! What a plugin tries to get out of the sandbox, and what stops it.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use engine_plugins::host::{Kv, Runtime};
use engine_plugins::{Action, Limits, Manifest, Refusal, Why};
use serde_json::{Value, json};

use crate::common::{asks, http, lines, manifest, module, raw, run, server, with_manifest};

fn get(url: &str) -> Value {
    json!({"op": "http", "request": {"url": url}})
}

/// A plugin that may talk to the address in its settings.
fn talks() -> Value {
    let mut m = manifest();
    m["hosts"] = json!(["api.example.com", "setting:address"]);
    m["settings"] = json!([{"key": "address", "label": "Address", "kind": "url"}]);
    m
}

#[tokio::test]
async fn files_sockets_and_a_clock_are_not_there() {
    let rt = Runtime::new(true).unwrap();
    for (from, name) in [
        ("wasi_snapshot_preview1", "path_open"),
        ("wasi_snapshot_preview1", "sock_send"),
        ("wasi_snapshot_preview1", "clock_time_get"),
        ("env", "open"),
        ("swiftly", "read_file"),
    ] {
        let wat = format!(
            r#"(module (import "{from}" "{name}" (func)) (memory (export "memory") 1)
              (func (export "alloc") (param i32) (result i32) (i32.const 0))
              (func (export "on_event") (param i32 i32) (result i32) (i32.const 0)))"#
        );
        let w = with_manifest(wat::parse_str(wat).unwrap(), &manifest());
        let Err(Refusal::Invalid(why)) = rt.compile(&w) else {
            panic!("{from}.{name} was taken");
        };
        assert!(why.contains(name), "{why}");
    }
    let r = run(
        asks(
            &manifest(),
            &[json!({"op": "read_file", "path": "/etc/passwd"})],
        ),
        Limits::default(),
        None,
        Kv::new(),
    )
    .await;
    assert_eq!(lines(&r.report), ["{'error':'not_understood','ok':false}"]);
}

#[tokio::test]
async fn an_endless_loop_ends_by_fuel_and_by_time() {
    let body = "(loop $l (br $l)) (i32.const 0)";
    let r = run(
        raw(&manifest(), body),
        Limits {
            fuel: 1_000_000,
            ..Limits::default()
        },
        None,
        Kv::new(),
    )
    .await;
    assert_eq!(r.report.result, Err(Why::Time));
    let from = Instant::now();
    let slow = Limits {
        fuel: u64::MAX,
        compute: Duration::from_millis(200),
        ..Limits::default()
    };
    let r = run(raw(&manifest(), body), slow, None, Kv::new()).await;
    assert_eq!(r.report.result, Err(Why::Time));
    assert!(
        from.elapsed() < Duration::from_secs(5),
        "{:?}",
        from.elapsed()
    );
}

#[tokio::test]
async fn the_start_function_is_limited_too() {
    let w = module(
        &manifest(),
        "(func $s (loop $l (br $l))) (start $s)",
        1,
        "(i32.const 0)",
    );
    let r = run(
        w,
        Limits {
            fuel: 1_000_000,
            ..Limits::default()
        },
        None,
        Kv::new(),
    )
    .await;
    assert_eq!(r.report.result, Err(Why::Time));
}

#[tokio::test]
async fn memory_has_an_end() {
    let grow = "(loop $l (drop (memory.grow (i32.const 16))) (br $l)) (i32.const 0)";
    let r = run(raw(&manifest(), grow), Limits::default(), None, Kv::new()).await;
    assert_eq!(r.report.result, Err(Why::Memory));
    // More than allowed from the start.
    let r = run(
        module(&manifest(), "", 1025, "(i32.const 0)"),
        Limits::default(),
        None,
        Kv::new(),
    )
    .await;
    assert_eq!(r.report.result, Err(Why::Memory));
}

#[tokio::test]
async fn a_crash_stays_inside() {
    for body in [
        "unreachable",
        "(i32.div_s (i32.const 1) (i32.const 0))",
        "(i32.load (i32.const -4))",
        "(call $call (i32.const -10) (i32.const 100))",
        "(call $call (i32.const 0) (i32.const -1))",
        "(drop (call $call (i32.const 0) (i32.const 1))) (call $take (i32.const -2) (i32.const 1000))",
    ] {
        let r = run(raw(&manifest(), body), Limits::default(), None, Kv::new()).await;
        assert!(
            matches!(r.report.result, Err(Why::Crash | Why::Calls)),
            "{body}: {:?}",
            r.report.result
        );
    }
    let deep = module(
        &manifest(),
        "(func $f (call $f) (call $f))",
        1,
        "(call $f) (i32.const 0)",
    );
    let r = run(deep, Limits::default(), None, Kv::new()).await;
    assert_eq!(r.report.result, Err(Why::Crash));
    let r = run(
        raw(&manifest(), "(i32.const 7)"),
        Limits::default(),
        None,
        Kv::new(),
    )
    .await;
    assert_eq!(r.report.result, Err(Why::Answer));
}

#[tokio::test]
async fn calls_to_the_server_are_counted() {
    let w = raw(
        &manifest(),
        "(loop $l (drop (call $call (i32.const 0) (i32.const 1))) (br $l)) (i32.const 0)",
    );
    let r = run(w, Limits::default(), None, Kv::new()).await;
    assert_eq!(r.report.result, Err(Why::Calls));
}

#[tokio::test]
async fn only_hosts_of_the_manifest_are_reached() {
    let (url, hits, seen) = server(http("200 OK", "Content-Type: text/plain\r\n", "hello")).await;
    let (other, others, _) = server(http("200 OK", "", "")).await;
    let port = url.rsplit(':').next().unwrap().to_owned();
    let r = run(
        asks(
            &talks(),
            &[
                get(&other),
                get("http://192.168.1.1/"),
                get("http://169.254.169.254/latest/meta-data"),
                get(&format!("http://localhost:{port}/")),
                get(&format!("https://127.0.0.1:{port}/")),
                get("http://api.example.com/"),
                get("https://api.example.com:444/"),
                get("https://api.example.com.evil.example/"),
                get("https://u:p@api.example.com/"),
                get("file:///etc/passwd"),
                json!({"op": "http", "request": {"url": url, "headers": {"Host": "x"}}}),
                json!({"op": "http", "request": {"method": "POST", "url": format!("{url}/in?a=1"), "body": "film", "headers": {"X-Key": "k"}}}),
            ],
        ),
        Limits { requests: 20, ..Limits::default() },
        Some(format!("{url}/any/path")),
        Kv::new(),
    )
    .await;
    assert_eq!(r.report.result, Ok(()));
    let l = lines(&r.report);
    assert_eq!(l.len(), 12, "{l:?}");
    for (i, x) in l[..8].iter().enumerate() {
        let want = if i == 2 {
            "address_not_valid"
        } else {
            "host_not_allowed"
        };
        assert!(x.contains(want), "{i}: {x}");
    }
    assert!(l[8].contains("address_not_valid") && l[9].contains("address_not_valid"));
    assert!(l[10].contains("header_not_allowed"));
    assert!(
        l[11].contains("'status':200") && l[11].contains("hello"),
        "{}",
        l[11]
    );
    assert_eq!(
        (hits.load(Ordering::SeqCst), others.load(Ordering::SeqCst)),
        (1, 0)
    );
    let sent = seen.lock().unwrap()[0].to_lowercase();
    assert!(
        sent.starts_with("post /in?a=1") && sent.contains("x-key: k") && sent.ends_with("film")
    );
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (other, others, _) = server(http("200 OK", "", "secret")).await;
    let (url, _, _) = server(http("302 Found", &format!("Location: {other}/\r\n"), "")).await;
    let r = run(
        asks(&talks(), &[get(&url)]),
        Limits::default(),
        Some(url.clone()),
        Kv::new(),
    )
    .await;
    assert!(lines(&r.report)[0].contains("'status':302"));
    assert_eq!(others.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_huge_answer_is_cut_off() {
    let big = "x".repeat(engine_plugins::net::MAX_ANSWER + 1);
    let (url, _, _) = server(http("200 OK", "", &big)).await;
    let r = run(
        asks(&talks(), &[get(&url)]),
        Limits::default(),
        Some(url.clone()),
        Kv::new(),
    )
    .await;
    assert_eq!(
        lines(&r.report),
        ["{'error':'answer_too_large','ok':false}"]
    );
    // The same without a length up front.
    let (url, _, _) =
        server(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{big}").into_bytes()).await;
    let r = run(
        asks(&talks(), &[get(&url)]),
        Limits::default(),
        Some(url.clone()),
        Kv::new(),
    )
    .await;
    assert_eq!(
        lines(&r.report),
        ["{'error':'answer_too_large','ok':false}"]
    );
}

#[tokio::test]
async fn a_silent_server_ends_with_the_total_time() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let from = Instant::now();
    let short = Limits {
        total: Duration::from_millis(300),
        compute: Duration::from_millis(100),
        ..Limits::default()
    };
    let r = run(
        asks(&talks(), &[get(&url), get(&url)]),
        short,
        Some(url.clone()),
        Kv::new(),
    )
    .await;
    assert_eq!(r.report.result, Err(Why::Time));
    assert!(from.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn only_declared_rights_and_only_the_event_itself() {
    let mut m = manifest();
    m["rights"] = json!(["played"]);
    let act = |a: Value| json!({"op": "action", "action": a});
    let r = run(
        asks(
            &m,
            &[
                act(json!({"type": "mark_played"})),
                act(json!({"type": "add_tag", "tag": "x"})),
                act(json!({"type": "notify", "text": "x"})),
                act(json!({"type": "delete_user", "user": "x"})),
                // Somebody else's id is not a thing that can be said.
                act(json!({"type": "mark_played", "user": "03030303030303030303030303030303"})),
            ],
        ),
        Limits::default(),
        None,
        Kv::new(),
    )
    .await;
    let l = lines(&r.report);
    assert_eq!(l[0], "{'ok':true}");
    assert!(l[1].contains("right_missing") && l[2].contains("right_missing"));
    assert!(
        l[3].contains("not_understood") && l[4].contains("not_understood"),
        "{l:?}"
    );
    let notes = r.notes.0.lock().unwrap();
    let h = crate::common::stop();
    assert_eq!(*notes, [(h.user, h.item, Action::MarkPlayed {})]);
}

#[tokio::test]
async fn the_store_is_kept_only_when_the_event_got_through() {
    let set = json!({"op": "kv_set", "key": "n", "value": "1"});
    let r = run(
        asks(
            &manifest(),
            &[set.clone(), json!({"op": "kv_get", "key": "n"})],
        ),
        Limits::default(),
        None,
        Kv::new(),
    )
    .await;
    assert_eq!(lines(&r.report)[1], "{'ok':true,'value':'1'}");
    assert_eq!(r.report.kv.unwrap()["n"], "1");
    // Over the limit: refused, and what was there stays.
    let tight = Limits {
        kv: 10,
        ..Limits::default()
    };
    let r = run(
        asks(
            &manifest(),
            &[json!({"op": "kv_set", "key": "n", "value": "0123456789"})],
        ),
        tight,
        None,
        Kv::new(),
    )
    .await;
    assert!(lines(&r.report)[0].contains("store_full"));
    let text = set.to_string().replace('"', "\\22");
    let w = module(
        &manifest(),
        &format!("(data (i32.const 5000) \"{text}\")"),
        1,
        &format!(
            "(drop (call $call (i32.const 5000) (i32.const {}))) unreachable",
            set.to_string().len()
        ),
    );
    let r = run(w, Limits::default(), None, Kv::new()).await;
    assert_eq!((r.report.result, r.report.kv), (Err(Why::Crash), None));
}

#[test]
fn a_manifest_says_the_truth_or_is_refused() {
    let of = |m: &Value| Manifest::of(&raw(m, "(i32.const 0)"));
    assert!(of(&manifest()).is_ok());
    let mut newer = manifest();
    newer["api"] = json!(2);
    newer["what_is_this"] = json!(true);
    assert_eq!(of(&newer), Err(Refusal::TooNew));
    for (key, v) in [
        ("id", json!("../evil")),
        ("id", json!("ab")),
        ("name", json!("")),
        ("name", json!("Good\u{202e}live")),
        ("name", json!("two\nlines")),
        ("events", json!([])),
        ("events", json!(["everything"])),
        ("hosts", json!(["*"])),
        ("hosts", json!(["192.168.1.1"])),
        ("hosts", json!(["setting:nothing"])),
        ("rights", json!(["admin"])),
        ("api", json!(0)),
        ("extra", json!(1)),
    ] {
        let mut m = manifest();
        m[key] = v.clone();
        assert!(matches!(of(&m), Err(Refusal::Invalid(_))), "{key} {v}");
    }
}
