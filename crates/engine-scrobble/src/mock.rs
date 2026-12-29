//! A local HTTP server that records every request and answers from a script: stands in for
//! ListenBrainz and Last.fm in tests (no network).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    /// Path and query.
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
    /// The value of a form field of the body (percent-decoded).
    pub fn form(&self, key: &str) -> Option<String> {
        self.text().split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == key).then(|| decode(v))
        })
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(hx) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(hx, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

type Answer = (u16, String, Vec<(String, String)>);

#[derive(Default)]
struct Script {
    queued: HashMap<String, VecDeque<Answer>>,
    fixed: HashMap<String, Answer>,
}

pub struct Server {
    pub addr: SocketAddr,
    reqs: Arc<Mutex<Vec<Req>>>,
    script: Arc<Mutex<Script>>,
    count: watch::Receiver<usize>,
}

impl Server {
    pub async fn start() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let reqs: Arc<Mutex<Vec<Req>>> = Arc::default();
        let script: Arc<Mutex<Script>> = Arc::default();
        let (tx, rx) = watch::channel(0usize);
        let (r2, s2) = (Arc::clone(&reqs), Arc::clone(&script));
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else {
                    break;
                };
                let (r3, s3, tx) = (Arc::clone(&r2), Arc::clone(&s2), tx.clone());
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
                    let first = lines.next().unwrap_or("").to_owned();
                    let mut parts = first.split(' ');
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts.next().unwrap_or("").to_owned();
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
                    let bare = path.split('?').next().unwrap_or("").to_owned();
                    let (status, text, extra) = {
                        let mut s = s3.lock().unwrap();
                        let q = s.queued.get_mut(&bare).and_then(VecDeque::pop_front);
                        q.or_else(|| s.fixed.get(&bare).cloned()).unwrap_or((
                            200,
                            "{}".into(),
                            vec![],
                        ))
                    };
                    let mut out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        text.len()
                    );
                    for (k, v) in extra {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    out.push_str(&text);
                    let _ = sock.write_all(out.as_bytes()).await;
                    let n = {
                        let mut g = r3.lock().unwrap();
                        g.push(Req {
                            method,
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
        }
    }

    /// The base address, without a trailing slash.
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every request to `path` is answered like this (until a queued answer comes first).
    pub fn always(&self, path: &str, status: u16, body: &str) {
        self.script
            .lock()
            .unwrap()
            .fixed
            .insert(path.to_owned(), (status, body.to_owned(), vec![]));
    }

    /// The next answers to `path`, in order.
    pub fn then(&self, path: &str, status: u16, body: &str) {
        self.then_with(path, status, body, &[]);
    }

    pub fn then_with(&self, path: &str, status: u16, body: &str, headers: &[(&str, &str)]) {
        self.script
            .lock()
            .unwrap()
            .queued
            .entry(path.to_owned())
            .or_default()
            .push_back((
                status,
                body.to_owned(),
                headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            ));
    }

    pub fn seen(&self) -> Vec<Req> {
        self.reqs.lock().unwrap().clone()
    }

    /// Requests to one path (query ignored).
    pub fn seen_at(&self, path: &str) -> Vec<Req> {
        self.seen()
            .into_iter()
            .filter(|r| r.path.split('?').next() == Some(path))
            .collect()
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
