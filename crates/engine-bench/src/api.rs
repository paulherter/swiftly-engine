//! `engine-bench api`: latency of the browse calls a client opens its home screen with, against a
//! running engine that has scanned the synthetic library. Plain HTTP/1.1 over a fresh connection
//! per request (like `bench/engine.sh`), so the numbers include accept and parse, not just SQL.
//! Writes `bench/results/<commit>.md` (ARCHITECTURE.md section 1: `Latest` and search p99).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// One measured call.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub path: String,
    pub limit_ms: Option<f64>,
    pub samples_ms: Vec<f64>,
    /// Items in the last answer (a call that answers nothing proves nothing).
    pub answered: usize,
}

/// The value at percentile `p` (0..=100) of `v`, nearest rank. `NaN` for an empty list.
pub fn percentile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * (s.len() as f64 - 1.0)).round() as usize;
    s[rank.min(s.len() - 1)]
}

impl Series {
    pub fn p50(&self) -> f64 {
        percentile(&self.samples_ms, 50.0)
    }
    pub fn p95(&self) -> f64 {
        percentile(&self.samples_ms, 95.0)
    }
    pub fn p99(&self) -> f64 {
        percentile(&self.samples_ms, 99.0)
    }
    /// `true` when there is no limit or the p99 is below it.
    pub fn passes(&self) -> bool {
        self.answered > 0 && self.limit_ms.is_none_or(|l| self.p99() < l)
    }
}

/// A minimal HTTP/1.1 exchange: `(status, body)`.
pub fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<(u16, Vec<u8>), String> {
    let mut s =
        TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(|e| e.to_string())?;
    let mut auth = String::from(
        "MediaBrowser Client=\"bench\", Device=\"bench\", DeviceId=\"bench-api\", Version=\"1\"",
    );
    if let Some(t) = token {
        auth.push_str(&format!(", Token=\"{t}\""));
    }
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {auth}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    match body {
        Some(b) => req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        )),
        None => req.push_str("\r\n"),
    }
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no header end")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("no status")?;
    let mut body = raw[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = dechunk(&body);
    }
    Ok((status, body))
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(nl) = b.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&b[..nl])
            .ok()
            .and_then(|h| usize::from_str_radix(h.split(';').next().unwrap_or("").trim(), 16).ok())
            .unwrap_or(0);
        if size == 0 || b.len() < nl + 2 + size {
            break;
        }
        out.extend_from_slice(&b[nl + 2..nl + 2 + size]);
        b = b.get(nl + 2 + size + 2..).unwrap_or(&[]);
    }
    out
}

/// Items in an answer: `Items` (browse) or `SearchHints`, or a bare array (`Latest`).
pub fn answer_len(body: &[u8]) -> usize {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return 0;
    };
    match &v {
        serde_json::Value::Array(a) => a.len(),
        o => ["Items", "SearchHints"]
            .iter()
            .find_map(|k| o.get(k).and_then(|x| x.as_array()).map(Vec::len))
            .unwrap_or(0),
    }
}

/// Times `requests` calls of `path` after `warmup` unmeasured ones.
pub fn measure(
    addr: SocketAddr,
    token: &str,
    name: &str,
    paths: &[String],
    limit_ms: Option<f64>,
    warmup: usize,
    requests: usize,
) -> Result<Series, String> {
    let mut samples = Vec::with_capacity(requests);
    let mut answered = 0;
    for i in 0..warmup + requests {
        let path = &paths[i % paths.len()];
        let t = Instant::now();
        let (status, body) = http(addr, "GET", path, Some(token), None)?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if status != 200 {
            return Err(format!("{name}: {path} answered {status}"));
        }
        answered = answered.max(answer_len(&body));
        if i >= warmup {
            samples.push(ms);
        }
    }
    Ok(Series {
        name: name.to_owned(),
        path: paths.join(" , "),
        limit_ms,
        samples_ms: samples,
        answered,
    })
}

/// The markdown file for `bench/results/<commit>.md`.
pub fn render(commit: &str, machine: &str, date: &str, size: &str, series: &[Series]) -> String {
    let mut out = format!(
        "# API latency {commit}\n\n{date}, machine {machine}, library {size}, release build, fresh connection per request.\n\n\
         | call | n | p50 | p95 | p99 | limit | status | answered |\n|---|---|---|---|---|---|---|---|\n"
    );
    for s in series {
        let limit = s
            .limit_ms
            .map_or("-".to_owned(), |l| format!("p99 < {l:.0} ms"));
        let status = match (s.limit_ms, s.passes()) {
            (None, _) => "info",
            (_, true) => "pass",
            _ => "FAIL",
        };
        out.push_str(&format!(
            "| {} | {} | {:.1} ms | {:.1} ms | {:.1} ms | {} | {} | {} |\n",
            s.name,
            s.samples_ms.len(),
            s.p50(),
            s.p95(),
            s.p99(),
            limit,
            status,
            s.answered
        ));
    }
    out.push_str("\nCalls:\n\n");
    for s in series {
        out.push_str(&format!("- {}: `{}`\n", s.name, s.path));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 50.0), 51.0);
        assert_eq!(percentile(&v, 99.0), 99.0);
        assert!(percentile(&[], 99.0).is_nan());
    }

    #[test]
    fn a_call_that_answers_nothing_does_not_pass() {
        let s = Series {
            name: "x".into(),
            path: "/x".into(),
            limit_ms: Some(50.0),
            samples_ms: vec![1.0; 10],
            answered: 0,
        };
        assert!(!s.passes());
    }

    #[test]
    fn chunked_bodies_are_joined() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abcde");
    }
}
