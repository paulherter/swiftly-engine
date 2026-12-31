//! The only way out for a plugin. It never opens a connection itself: it names an address, and the
//! server checks it against the manifest and sends the request.
//!
//! - A name from the manifest: HTTPS only, and only while the name points to a public address, so a
//!   plugin can not reach into the home through a name of its author.
//! - The address an administrator typed into a setting: exactly that scheme, host and port. It may
//!   be at home when it was at home as it was saved; a public one stays public ([`Place`]).
//! - The machine of the server itself and the addresses of cloud metadata: never.
//! - Redirects are never followed, no proxy, an answer has at most 1 MiB, nothing is unpacked.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use engine_requests::net::{check_fetch_url, is_lan};
use reqwest::Method;
use reqwest::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use swiftly_net::Url;

use crate::Refusal;
use crate::manifest::{Host, Manifest};
use crate::source::{Fetch, public};

pub const MAX_ANSWER: usize = 1024 * 1024;
const MAX_REQUEST: usize = 1024 * 1024;
const MAX_HEADERS: usize = 20;
/// One request, from the name to the last byte.
pub const REQUEST_TIME: Duration = Duration::from_secs(10);
const DOWNLOAD_TIME: Duration = Duration::from_secs(20);
const LOOKUP_TIME: Duration = Duration::from_secs(5);
const MAX_HOPS: usize = 5;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(default = "get")]
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
}

fn get() -> String {
    "GET".into()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub status: u16,
    pub content_type: String,
    /// The answer as text; bytes that are none become U+FFFD.
    pub body: String,
}

/// Where an address leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Public,
    Home,
    /// The server itself, cloud metadata, or no address of one machine.
    Never,
}

/// The IPv4 address inside of an IPv6 one that is only a way to it (mapped, NAT64, 6to4).
fn inner(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v) = ip.to_canonical() else {
        return ip.to_canonical();
    };
    let s = v.segments();
    let v4 = |a: u16, b: u16| {
        let ([a, b], [c, d]) = (a.to_be_bytes(), b.to_be_bytes());
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    };
    match s {
        [0x64, 0xff9b, 0, 0, 0, 0, a, b] => v4(a, b),
        [0, 0, 0, 0, 0, 0, a, b] if a != 0 => v4(a, b),
        [0x2002, a, b, ..] => v4(a, b),
        _ => IpAddr::V6(v),
    }
}

pub fn place(ip: IpAddr) -> Place {
    // Metadata of clouds that is not link-local: Alibaba, Oracle, Azure, AWS, Google.
    const V4: [[u8; 4]; 3] = [[100, 100, 100, 200], [192, 0, 0, 192], [168, 63, 129, 16]];
    const V6: [[u16; 8]; 2] = [
        [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254],
        [0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254],
    ];
    let ip = inner(ip);
    let never = match ip {
        IpAddr::V4(v) => {
            v.octets()[0] == 0
                || v.is_loopback()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_broadcast()
                || V4.contains(&v.octets())
        }
        IpAddr::V6(v) => {
            v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (v.segments()[0] & 0xffc0) == 0xfe80
                || V6.contains(&v.segments())
        }
    };
    if never {
        Place::Never
    } else if is_lan(ip) {
        Place::Home
    } else {
        Place::Public
    }
}

fn literal(u: &Url) -> Option<IpAddr> {
    u.host_str()?.trim_matches(['[', ']']).parse().ok()
}

/// Looks up names and gives back only the addresses that may be used.
#[derive(Debug, Clone, Copy)]
struct Names {
    /// Addresses at home count too.
    home: bool,
    /// The tests have their servers on this machine.
    loopback: bool,
}

impl Names {
    fn may(self, ip: IpAddr) -> bool {
        match place(ip) {
            Place::Public => true,
            Place::Home => self.home,
            Place::Never => self.home && self.loopback && ip.is_loopback(),
        }
    }
}

impl reqwest::dns::Resolve for Names {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let (me, host) = (*self, name.as_str().to_owned());
        Box::pin(async move {
            let ok: Vec<_> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| me.may(a.ip()))
                .collect();
            if ok.is_empty() {
                return Err("the name leads nowhere a plugin may go".into());
            }
            Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Where one plugin may connect to, with the addresses from its settings filled in.
#[derive(Debug, Clone, Default)]
pub struct Allowed {
    names: Vec<(String, u16)>,
    /// And whether it may be at home.
    typed: Vec<(Url, bool)>,
}

impl Allowed {
    /// `setting`: the address in it, and whether it was at home when it was saved.
    pub fn new(m: &Manifest, setting: impl Fn(&str) -> Option<(String, bool)>) -> Allowed {
        let mut a = Allowed::default();
        for h in m.hosts().unwrap_or_default() {
            match h {
                Host::Name(n, p) => a.names.push((n, p)),
                Host::Setting(key) => {
                    a.typed.extend(
                        setting(&key).and_then(|(u, h)| Some((check_fetch_url(&u).ok()?, h))),
                    );
                }
            }
        }
        a
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub struct Net {
    public: reqwest::Client,
    typed_public: reqwest::Client,
    typed_home: reqwest::Client,
    names: Names,
}

fn client(names: Names, https: bool) -> Result<reqwest::Client, String> {
    let b = reqwest::Client::builder();
    b.dns_resolver(Arc::new(names))
        .https_only(https)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(REQUEST_TIME)
        .user_agent("Swiftly-Engine-Plugin")
        .build()
        .map_err(|_| "cannot start the HTTP client".to_owned())
}

/// Headers the connection itself needs or that speak for the server.
fn own_header(n: &HeaderName) -> bool {
    let n = n.as_str();
    matches!(
        n,
        "host"
            | "connection"
            | "content-length"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "keep-alive"
            | "expect"
            | "forwarded"
            | "via"
    ) || n.starts_with("proxy-")
        || n.starts_with("x-forwarded-")
        || n.starts_with("sec-")
}

/// The body up to `max` bytes; `None` when it is longer or breaks off.
async fn capped(mut r: reqwest::Response, max: usize) -> Result<Vec<u8>, &'static str> {
    if r.content_length().is_some_and(|n| n > max as u64) {
        return Err("answer_too_large");
    }
    let mut out = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| failed(&e))? {
        if out.len() + c.len() > max {
            return Err("answer_too_large");
        }
        out.extend_from_slice(&c);
    }
    Ok(out)
}

/// Why, without the address.
fn failed(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timeout"
    } else {
        "unreachable"
    }
}

impl Net {
    /// `loopback`: only for tests, whose servers are on this machine.
    pub fn new(loopback: bool) -> Result<Net, String> {
        let names = |home| Names { home, loopback };
        Ok(Net {
            public: client(names(false), true)?,
            typed_public: client(names(false), false)?,
            typed_home: client(names(true), false)?,
            names: names(true),
        })
    }

    /// Is this address at home? `None`: it leads nowhere a plugin may go, or nowhere at all.
    pub async fn is_home(&self, u: &Url) -> Option<bool> {
        let all: Vec<IpAddr> = match literal(u) {
            Some(ip) => vec![ip],
            None => {
                let name = (u.host_str()?, 0);
                let found = tokio::time::timeout(LOOKUP_TIME, tokio::net::lookup_host(name));
                found.await.ok()?.ok()?.map(|a| a.ip()).collect()
            }
        };
        let mut all = all.into_iter().filter(|ip| self.names.may(*ip)).peekable();
        all.peek()?;
        // One public address is enough: then it is not a machine at home.
        Some(all.all(|ip| place(ip) != Place::Public))
    }

    /// One request of a plugin. The error is a word the plugin can read.
    pub async fn send(
        &self,
        allowed: &Allowed,
        req: Request,
        time: Duration,
    ) -> Result<Answer, &'static str> {
        let url = check_fetch_url(&req.url).map_err(|_| "address_not_valid")?;
        let named = url.scheme() == "https"
            && allowed
                .names
                .iter()
                .any(|(h, p)| url.host_str() == Some(h) && url.port_or_known_default() == Some(*p));
        let client = if named {
            &self.public
        } else if let Some((_, home)) = allowed.typed.iter().find(|(t, _)| same_origin(t, &url)) {
            // The resolver sees names only, never an address of numbers.
            let names = Names {
                home: *home,
                ..self.names
            };
            if literal(&url).is_some_and(|ip| !names.may(ip)) {
                return Err("host_not_allowed");
            }
            if *home {
                &self.typed_home
            } else {
                &self.typed_public
            }
        } else {
            return Err("host_not_allowed");
        };
        let method = match req.method.as_str() {
            "GET" => Method::GET,
            "HEAD" => Method::HEAD,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            _ => return Err("method_not_allowed"),
        };
        if req.headers.len() > MAX_HEADERS {
            return Err("too_many_headers");
        }
        let mut r = client
            .request(method, url.as_str())
            .timeout(time.min(REQUEST_TIME));
        for (n, v) in &req.headers {
            let n = HeaderName::from_bytes(n.as_bytes()).map_err(|_| "header_not_valid")?;
            let v = HeaderValue::from_str(v).map_err(|_| "header_not_valid")?;
            if own_header(&n) {
                return Err("header_not_allowed");
            }
            r = r.header(n, v);
        }
        if let Some(b) = req.body {
            if b.len() > MAX_REQUEST {
                return Err("body_too_large");
            }
            r = r.body(b);
        }
        let r = r.send().await.map_err(|e| failed(&e))?;
        let status = r.status().as_u16();
        let content_type = r
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = capped(r, MAX_ANSWER).await?;
        Ok(Answer {
            status,
            content_type,
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }

    /// Reads a list or a file of a source. Pages like GitHub answer with a redirect: it is followed
    /// by hand, over HTTPS to public addresses only.
    pub async fn download(&self, address: &Url, max: usize) -> Result<Vec<u8>, Refusal> {
        let gone = |why: &str| Refusal::Unreachable(why.to_owned());
        let run = async {
            let mut url = public(address.as_str())?;
            for _ in 0..=MAX_HOPS {
                let r = self
                    .public
                    .get(url.as_str())
                    .timeout(DOWNLOAD_TIME)
                    .send()
                    .await
                    .map_err(|e| gone(failed(&e)))?;
                if r.status().is_redirection() {
                    url = r
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|l| url.join(l).ok())
                        .and_then(|u| public(u.as_str()).ok())
                        .ok_or_else(|| gone("redirect to an address that is not public"))?;
                    continue;
                }
                if !r.status().is_success() {
                    return Err(gone(&format!("answered {}", r.status().as_u16())));
                }
                return capped(r, max).await.map_err(gone);
            }
            Err(gone("too many redirects"))
        };
        tokio::time::timeout(DOWNLOAD_TIME, run)
            .await
            .map_err(|_| gone("timeout"))?
    }
}

/// The real way to a source.
pub struct Web {
    pub net: Arc<Net>,
    pub rt: tokio::runtime::Handle,
}

impl Fetch for Web {
    fn get(&self, address: &Url, max: usize) -> Result<Vec<u8>, Refusal> {
        self.rt.block_on(self.net.download(address, max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name of the manifest that points into the home: no connection is made at all. The same
    /// name typed by an administrator is fine.
    #[tokio::test]
    async fn a_public_name_that_points_home_is_a_dead_end() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let url = format!("https://localhost:{port}/");
        let ask = || Request {
            method: get(),
            url: url.clone(),
            headers: BTreeMap::new(),
            body: None,
        };
        let net = Net::new(true).unwrap();
        let named = Allowed {
            names: vec![("localhost".into(), port)],
            typed: vec![],
        };
        let e = net.send(&named, ask(), REQUEST_TIME).await.unwrap_err();
        assert_eq!(e, "unreachable");
        let wait = Duration::from_millis(100);
        assert!(tokio::time::timeout(wait, l.accept()).await.is_err());
        let typed = Allowed {
            names: vec![],
            typed: vec![(Url::parse(&url).unwrap(), false)],
        };
        let e = net.send(&typed, ask(), REQUEST_TIME).await.unwrap_err();
        assert_eq!(e, "unreachable", "it was public when it was saved");
        assert!(tokio::time::timeout(wait, l.accept()).await.is_err());
        let typed = Allowed {
            names: vec![],
            typed: vec![(Url::parse(&url).unwrap(), true)],
        };
        let own = Net::new(false).unwrap();
        assert!(own.send(&typed, ask(), REQUEST_TIME).await.is_err());
        assert!(tokio::time::timeout(wait, l.accept()).await.is_err());
        let (sent, came) = tokio::join!(net.send(&typed, ask(), wait), l.accept());
        assert!(sent.is_err() && came.is_ok());
    }

    /// A name of a source that points into the home is a dead end too.
    #[tokio::test]
    async fn a_source_never_leads_home() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let net = Net::new(true).unwrap();
        for a in [
            format!("https://localhost:{port}/index.json"),
            format!("https://127.0.0.1:{port}/index.json"),
            format!("http://localhost:{port}/index.json"),
        ] {
            assert!(net.download(&Url::parse(&a).unwrap(), 10).await.is_err());
        }
        let wait = Duration::from_millis(100);
        assert!(tokio::time::timeout(wait, l.accept()).await.is_err());
    }

    #[tokio::test]
    async fn every_address_has_its_place() {
        for (ip, is) in [
            ("93.184.216.34", Place::Public),
            ("2606:4700::1111", Place::Public),
            ("192.168.1.2", Place::Home),
            ("100.64.0.1", Place::Home),
            ("fd12::1", Place::Home),
            ("::ffff:10.0.0.1", Place::Home),
            ("64:ff9b::192.168.1.2", Place::Home),
            ("2002:c0a8:102::1", Place::Home),
            ("::192.168.1.2", Place::Home),
            ("127.0.0.1", Place::Never),
            ("::1", Place::Never),
            ("0.0.0.0", Place::Never),
            ("::ffff:127.0.0.1", Place::Never),
            ("64:ff9b::127.0.0.1", Place::Never),
            ("169.254.169.254", Place::Never),
            ("100.100.100.200", Place::Never),
            ("168.63.129.16", Place::Never),
            ("fd00:ec2::254", Place::Never),
            ("fe80::1", Place::Never),
        ] {
            assert_eq!(place(ip.parse().unwrap()), is, "{ip}");
        }
        let net = Net::new(false).unwrap();
        for (a, home) in [
            ("http://192.168.1.2:8123/x", Some(true)),
            ("http://93.184.216.34/x", Some(false)),
            ("http://127.0.0.1/x", None),
            ("http://localhost/x", None),
            ("http://[::1]/x", None),
            ("http://169.254.169.254/x", None),
        ] {
            assert_eq!(net.is_home(&Url::parse(a).unwrap()).await, home, "{a}");
        }
    }
}
