//! The own domain with HTTPS, from empty to green, both ways: a certificate of its own (from an imitation of
//! an ACME server) and a reverse proxy in front. Everything listens on 127.0.0.1; the domain is invented.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use data_encoding::BASE64URL_NOPAD as B64;
use engine_domain::{NewUser, UserRepo};
use engine_server::outside::Wiring;
use engine_server::serve::{Limits, serve, serve_on};
use engine_server::{App, Config, boot, default_scanner};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};

const DOMAIN: &str = "tv.example.org";
const DAY: i64 = 86_400;

trait Json {
    fn json(self, v: &Value) -> Self;
}

impl Json for reqwest::RequestBuilder {
    fn json(self, v: &Value) -> Self {
        self.header("content-type", "application/json")
            .body(v.to_string())
    }
}

/// A certificate authority of the test.
struct Ca {
    cert: rcgen::Certificate,
    issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
}

impl Ca {
    fn new() -> Ca {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        p.distinguished_name
            .push(rcgen::DnType::CommonName, "Test root");
        let cert = p.self_signed(&key).unwrap();
        Ca {
            cert,
            issuer: rcgen::Issuer::new(p, key),
        }
    }

    fn server(&self, name: &str) -> Arc<rustls::ServerConfig> {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .signed_by(&key, &self.issuer)
            .unwrap();
        let der = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.der().clone()], der)
                .unwrap(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mood {
    Good,
    /// The check of the domain finds nobody.
    Unreachable,
    /// The certificate names somebody else.
    WrongName,
    /// The certificate takes its time, until the mood changes.
    Slow,
}

/// What the imitation of Let's Encrypt remembers.
struct Acme {
    ca: Ca,
    base: String,
    /// Where the domain "leads".
    target: SocketAddr,
    mood: Mutex<Mood>,
    /// Days the certificate has been valid for and is valid still.
    days: Mutex<(i64, i64)>,
    nonces: Mutex<Vec<String>>,
    thumbprint: Mutex<String>,
    status: Mutex<&'static str>,
    pem: Mutex<String>,
    accounts: AtomicUsize,
    orders: AtomicUsize,
    /// The name the last order is for.
    name: Mutex<String>,
    /// A `Slow` order waits for its certificate.
    held: AtomicUsize,
}

type A = Arc<Acme>;

impl Acme {
    fn nonce(&self) -> String {
        let n = B64.encode(&rand::random::<[u8; 12]>());
        self.nonces.lock().unwrap().push(n.clone());
        n
    }

    fn answer(&self, status: StatusCode, at: &str, v: &Value) -> Response {
        (
            status,
            [
                ("replay-nonce", self.nonce()),
                ("location", format!("{}{at}", self.base)),
            ],
            axum::Json(v.clone()),
        )
            .into_response()
    }

    /// Takes a signed request apart: every nonce counts once, and the address is the signed one.
    fn open(&self, path: &str, body: &[u8]) -> (Value, Vec<u8>) {
        let v: Value = serde_json::from_slice(body).unwrap();
        let part = |n: &str| B64.decode(v[n].as_str().unwrap().as_bytes()).unwrap();
        let head: Value = serde_json::from_slice(&part("protected")).unwrap();
        let nonce = head["nonce"].as_str().unwrap();
        let mut all = self.nonces.lock().unwrap();
        let at = all.iter().position(|n| n == nonce).expect("a fresh nonce");
        all.remove(at);
        assert_eq!(head["url"], format!("{}{path}", self.base));
        (head, part("payload"))
    }

    fn order(&self) -> Value {
        let status = *self.status.lock().unwrap();
        let mut v = json!({
            "status": status,
            "identifiers": [{"type": "dns", "value": *self.name.lock().unwrap()}],
            "authorizations": [format!("{}/authz", self.base)],
            "finalize": format!("{}/finalize", self.base),
        });
        if status == "valid" {
            v["certificate"] = json!(format!("{}/cert", self.base));
        }
        v
    }

    fn authz(&self) -> Value {
        let s = match *self.status.lock().unwrap() {
            "pending" => "pending",
            "invalid" => "invalid",
            _ => "valid",
        };
        let error = (s == "invalid").then(|| json!({"type": "urn:ietf:params:acme:error:connection", "detail": "refused", "status": 400}));
        json!({
            "status": s,
            "identifier": {"type": "dns", "value": *self.name.lock().unwrap()},
            "challenges": [
                {"type": "http-01", "url": format!("{}/no", self.base), "token": "x", "status": "pending"},
                {"type": "tls-alpn-01", "url": format!("{}/chal", self.base), "token": "tok-1", "status": s, "error": error},
            ],
        })
    }

    /// RFC 8737: the certificate shown for `acme-tls/1` holds the hash of the token and the account's key.
    async fn look(&self) -> bool {
        let name = self.name.lock().unwrap().clone();
        let mut c = client_config();
        c.alpn_protocols = vec![b"acme-tls/1".to_vec()];
        let tcp = tokio::net::TcpStream::connect(self.target).await.unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(c))
            .connect(ServerName::try_from(name).unwrap(), tcp)
            .await
            .unwrap();
        let (_, s) = tls.get_ref();
        assert_eq!(s.alpn_protocol(), Some(b"acme-tls/1".as_slice()));
        let cert = s.peer_certificates().unwrap()[0].clone();
        let want = Sha256::digest(format!("tok-1.{}", self.thumbprint.lock().unwrap()));
        let (_, x) = x509_parser::parse_x509_certificate(&cert).unwrap();
        x.extensions().iter().any(|e| {
            e.oid.to_id_string() == "1.3.6.1.5.5.7.1.31" && e.critical && e.value[2..] == want[..]
        })
    }
}

async fn acme(target: SocketAddr, dir: &std::path::Path) -> (A, PathBuf) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("https://localhost:{}", l.local_addr().unwrap().port());
    let ca = Ca::new();
    let root = dir.join("root.pem");
    std::fs::write(&root, ca.cert.pem()).unwrap();
    let tls = ca.server("localhost");
    let a = Arc::new(Acme {
        ca,
        base,
        target,
        mood: Mutex::new(Mood::Good),
        days: Mutex::new((1, 89)),
        nonces: Mutex::default(),
        thumbprint: Mutex::default(),
        status: Mutex::new("pending"),
        pem: Mutex::default(),
        accounts: AtomicUsize::new(0),
        orders: AtomicUsize::new(0),
        name: Mutex::new(DOMAIN.to_owned()),
        held: AtomicUsize::new(0),
    });
    let r = Router::new()
        .route(
            "/dir",
            get(|State(a): State<A>| async move {
                let u = |p: &str| format!("{}/{p}", a.base);
                axum::Json(json!({"newNonce": u("nonce"), "newAccount": u("account"), "newOrder": u("order")}))
            }),
        )
        .route(
            "/nonce",
            get(|State(a): State<A>| async move { a.answer(StatusCode::OK, "", &json!({})) }),
        )
        .route(
            "/account",
            post(|State(a): State<A>, b: Bytes| async move {
                let (head, p) = a.open("/account", &b);
                let p: Value = serde_json::from_slice(&p).unwrap();
                assert_eq!(p["termsOfServiceAgreed"], true);
                assert!(p["contact"].as_array().is_none_or(Vec::is_empty), "nothing about the person");
                let k = &head["jwk"];
                let canon = format!(
                    r#"{{"crv":{},"kty":{},"x":{},"y":{}}}"#,
                    k["crv"], k["kty"], k["x"], k["y"]
                );
                *a.thumbprint.lock().unwrap() = B64.encode(&Sha256::digest(canon));
                a.accounts.fetch_add(1, Ordering::SeqCst);
                a.answer(StatusCode::CREATED, "/acct", &json!({"status": "valid"}))
            }),
        )
        .route(
            "/order",
            post(|State(a): State<A>, b: Bytes| async move {
                let (_, p) = a.open("/order", &b);
                if !p.is_empty() {
                    a.orders.fetch_add(1, Ordering::SeqCst);
                    let p: Value = serde_json::from_slice(&p).unwrap();
                    *a.name.lock().unwrap() = p["identifiers"][0]["value"].as_str().unwrap().to_owned();
                    *a.status.lock().unwrap() = "pending";
                    return a.answer(StatusCode::CREATED, "/order", &a.order());
                }
                a.answer(StatusCode::OK, "/order", &a.order())
            }),
        )
        .route(
            "/authz",
            post(|State(a): State<A>, b: Bytes| async move {
                a.open("/authz", &b);
                a.answer(StatusCode::OK, "/authz", &a.authz())
            }),
        )
        .route(
            "/chal",
            post(|State(a): State<A>, b: Bytes| async move {
                a.open("/chal", &b);
                let good = *a.mood.lock().unwrap() != Mood::Unreachable && a.look().await;
                *a.status.lock().unwrap() = if good { "ready" } else { "invalid" };
                let v = a.authz()["challenges"][1].clone();
                a.answer(StatusCode::OK, "/chal", &v)
            }),
        )
        .route(
            "/finalize",
            post(|State(a): State<A>, b: Bytes| async move {
                let (_, p) = a.open("/finalize", &b);
                while *a.mood.lock().unwrap() == Mood::Slow {
                    a.held.store(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let p: Value = serde_json::from_slice(&p).unwrap();
                let csr = B64.decode(p["csr"].as_str().unwrap().as_bytes()).unwrap();
                let mut csr = rcgen::CertificateSigningRequestParams::from_der(&csr.into()).unwrap();
                let (ago, left) = *a.days.lock().unwrap();
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                let at = |t: i64| x509_parser::time::ASN1Time::from_timestamp(t).unwrap().to_datetime();
                csr.params.not_before = at(now - ago * DAY);
                csr.params.not_after = at(now + left * DAY);
                if *a.mood.lock().unwrap() == Mood::WrongName {
                    csr.params.subject_alt_names =
                        vec![rcgen::SanType::DnsName("other.example.org".try_into().unwrap())];
                }
                *a.pem.lock().unwrap() = csr.signed_by(&a.ca.issuer).unwrap().pem();
                *a.status.lock().unwrap() = "valid";
                a.answer(StatusCode::OK, "/order", &a.order())
            }),
        )
        .route(
            "/cert",
            post(|State(a): State<A>, b: Bytes| async move {
                a.open("/cert", &b);
                let pem = a.pem.lock().unwrap().clone();
                ([("replay-nonce", a.nonce())], pem).into_response()
            }),
        )
        .with_state(Arc::clone(&a));
    tokio::spawn(serve_on(
        l,
        r,
        Limits::default(),
        Arc::new(engine_server::admit::Plain),
        Some(tls),
        std::future::pending(),
    ));
    (a, root)
}

/// Believes everything: the imitation looks at the certificate itself.
fn client_config() -> rustls::ClientConfig {
    #[derive(Debug)]
    struct Any;
    impl rustls::client::danger::ServerCertVerifier for Any {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Any))
        .with_no_client_auth()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The server as `main` runs it, on 127.0.0.1.
struct World {
    tmp: tempfile::TempDir,
    app: App,
    http: SocketAddr,
    /// At home, signed in as the administrator.
    c: reqwest::Client,
    token: String,
    stop: tokio::sync::watch::Sender<bool>,
}

fn config(tmp: &tempfile::TempDir, https: u16) -> Config {
    Config {
        config_dir: tmp.path().join("config"),
        cache_dir: tmp.path().join("cache"),
        media_dir: tmp.path().join("media"),
        backup_second_dir: tmp.path().join("none"),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        https_port: https,
        ..Config::default()
    }
}

impl World {
    async fn start(tmp: tempfile::TempDir, cfg: Config, leads_to: SocketAddr) -> World {
        let app = tokio::task::spawn_blocking(move || boot(&cfg, default_scanner()))
            .await
            .unwrap();
        // The proxy of a test sits at another address than 127.0.0.1, which the server trusts anyway.
        let router = app.router.clone().layer(axum::middleware::map_request(
            |mut r: Request<Body>| async move {
                if let Some(ip) = r.headers_mut().remove("x-test-peer") {
                    let a: SocketAddr = format!("{}:4000", ip.to_str().unwrap()).parse().unwrap();
                    r.extensions_mut().insert(ConnectInfo(a));
                }
                r
            },
        ));
        let o = app.outside().unwrap();
        o.wire(Wiring {
            bind: Some([127, 0, 0, 1].into()),
            leads_to: Some(leads_to),
        });
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let limits = Limits {
            body_timeout: Duration::from_secs(2),
            ..Limits::default()
        };
        tokio::spawn(Arc::clone(o).run(router.clone(), limits, stopped.clone()));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http = l.local_addr().unwrap();
        let mut s2 = stopped;
        tokio::spawn(serve(l, router, Limits::default(), async move {
            let _ = s2.wait_for(|s| *s).await;
        }));
        let mut w = World {
            tmp,
            app,
            http,
            c: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            token: String::new(),
            stop,
        };
        let r =
            w.c.post(w.at("/swiftly/v1/auth/login"))
                .json(&json!({"username": "alice", "password": "correct horse", "deviceId": "t"}))
                .send()
                .await
                .unwrap();
        w.token = body(r).await["token"].as_str().unwrap().to_owned();
        w
    }

    fn at(&self, path: &str) -> String {
        format!("http://{}{path}", self.http)
    }

    async fn call(&self, method: &str, path: &str, b: Value) -> (StatusCode, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut r = self
            .c
            .request(m, self.at(&format!("/swiftly/v1/admin/outside{path}")))
            .bearer_auth(&self.token);
        if !b.is_null() {
            r = r.json(&b);
        }
        let r = r.send().await.unwrap();
        (r.status(), body(r).await)
    }

    /// Looks at the page until `good` holds.
    async fn until(&self, what: &str, good: impl Fn(&Value) -> bool) -> Value {
        let t = Instant::now();
        loop {
            let (_, v) = self.call("GET", "", Value::Null).await;
            if good(&v) {
                return v;
            }
            assert!(t.elapsed() < Duration::from_secs(40), "{what}: {v}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn body(r: reqwest::Response) -> Value {
    serde_json::from_slice(&r.bytes().await.unwrap()).unwrap_or_default()
}

/// Somebody outside who knows the domain: `leads_to` stands for the DNS and the router.
fn visitor(root: &std::path::Path, leads_to: SocketAddr) -> reqwest::Client {
    let pem = std::fs::read(root).unwrap();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(DOMAIN, leads_to)
        .tls_certs_merge([reqwest::Certificate::from_pem(&pem).unwrap()])
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_own_certificate_from_empty_to_green() {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let here: SocketAddr = ([127, 0, 0, 1], port).into();
    let (acme, root) = acme(here, tmp.path()).await;
    let mut cfg = config(&tmp, port);
    cfg.acme_url = Some(format!("{}/dir", acme.base));
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, here).await;

    // Nothing is open and nobody was asked before somebody switches it on.
    let (_, v) = w.call("GET", "", Value::Null).await;
    assert_eq!((&v["state"], &v["domain"]), (&json!("off"), &json!("")));
    assert!(tokio::net::TcpStream::connect(here).await.is_err());
    let (st, v) = w
        .call("PUT", "", json!({"domain": DOMAIN, "tls": "own"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v.to_string().contains("terms"), "{v}");
    assert_eq!(acme.accounts.load(Ordering::SeqCst), 0);

    let (st, _) = w
        .call(
            "PUT",
            "",
            json!({"domain": format!("https://{DOMAIN}/"), "tls": "own", "acceptTerms": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let v = w.until("green", |v| v["state"] == "ok").await;
    assert_eq!(v["reason"], Value::Null);
    assert!(v["validUntil"].as_i64().unwrap() > 0);
    assert_eq!(v["proxy"], Value::Null, "nobody stands in front");

    // From outside: HTTPS with everything that belongs to it.
    let c = visitor(&root, here);
    let https = |p: &str| format!("https://{DOMAIN}{p}");
    let r = c.get(https("/swiftly/v1/health")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["strict-transport-security"], "max-age=86400");
    let login = json!({"username": "alice", "password": "correct horse", "deviceId": "x"});
    let r = c
        .post(https("/swiftly/v1/auth/login"))
        .header("x-swiftly-session", "cookie")
        .json(&login)
        .send()
        .await
        .unwrap();
    let cookies: Vec<_> = r.headers().get_all("set-cookie").iter().collect();
    assert_eq!(cookies.len(), 2);
    assert!(
        cookies
            .iter()
            .all(|c| c.to_str().unwrap().contains("; Secure"))
    );
    // The names of the accounts are for home only, whatever name or header the visitor writes.
    let public = |r: reqwest::RequestBuilder| async { body(r.send().await.unwrap()).await };
    assert_eq!(public(c.get(https("/Users/Public"))).await, json!([]));
    assert_eq!(
        public(c.get(https("/Users/Public")).header("host", "nas")).await,
        json!([])
    );
    // A forwarded port shows the visitor with the address of the machine, which is trusted: what the visitor
    // writes about themselves still counts for nothing here, neither for home nor for the password limit.
    for h in ["x-forwarded-for", "forwarded"] {
        let v = if h == "forwarded" {
            "for=192.168.1.20"
        } else {
            "192.168.1.20"
        };
        let r = c.get(https("/Users/Public")).header(h, v);
        assert_eq!(public(r).await, json!([]), "{h}");
        let r = c.get(https("/swiftly/v1/auth/users")).header(h, v);
        let v = public(r).await;
        assert!(!v.to_string().contains("alice"), "{h}: {v}");
    }

    // At home HTTP stays as it was: no Secure cookie, no HSTS. The public name leads to HTTPS.
    let r =
        w.c.post(w.at("/swiftly/v1/auth/login"))
            .header("x-swiftly-session", "cookie")
            .json(&login)
            .send()
            .await
            .unwrap();
    assert!(r.headers().get("strict-transport-security").is_none());
    assert!(
        r.headers()
            .get_all("set-cookie")
            .iter()
            .all(|c| !c.to_str().unwrap().contains("Secure"))
    );
    let to = |r: reqwest::Response| {
        let l = r
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_owned());
        (r.status(), l)
    };
    let (st, l) = to(w
        .c
        .get(w.at("/web/?a=1"))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap());
    assert_eq!(
        (st, l.as_deref()),
        (
            StatusCode::TEMPORARY_REDIRECT,
            Some("https://tv.example.org/web/?a=1")
        )
    );
    let from = |ip: &'static str, host: &'static str| {
        w.c.get(w.at("/swiftly/v1/health"))
            .header("host", host)
            .header("x-test-peer", ip)
            .send()
    };
    assert_eq!(
        from("203.0.113.9", "198.51.100.1").await.unwrap().status(),
        StatusCode::TEMPORARY_REDIRECT
    );
    for (ip, host) in [
        ("192.168.1.9", "192.168.1.5"),
        ("100.64.1.2", "100.64.0.9"),
        ("203.0.113.9", "nas.fritz.box"),
    ] {
        assert_eq!(
            from(ip, host).await.unwrap().status(),
            StatusCode::OK,
            "{ip}"
        );
    }

    // The bare address, or another name, learns nothing.
    let tcp = tokio::net::TcpStream::connect(here).await.unwrap();
    let other = tokio_rustls::TlsConnector::from(Arc::new(client_config()))
        .connect(ServerName::try_from("other.example.org").unwrap(), tcp)
        .await;
    assert!(other.is_err());

    // The socket of the web page lives over HTTPS too.
    let tcp = tokio::net::TcpStream::connect(here).await.unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(client_config()))
        .connect(ServerName::try_from(DOMAIN).unwrap(), tcp)
        .await
        .unwrap();
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut socket = format!("wss://{DOMAIN}/swiftly/v1/events")
        .into_client_request()
        .unwrap();
    socket
        .headers_mut()
        .insert("origin", format!("https://{DOMAIN}").parse().unwrap());
    let (_ws, r) = tokio_tungstenite::client_async(socket, tls).await.unwrap();
    assert_eq!(r.status().as_u16(), 101);

    // The key: readable by the server only, and in no answer.
    let dir = w.tmp.path().join("config/tls");
    let pem = std::fs::read_to_string(dir.join("certificate.pem")).unwrap();
    let key = pem
        .split("PRIVATE KEY-----")
        .nth(1)
        .unwrap()
        .trim()
        .lines()
        .next()
        .unwrap()
        .to_owned();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["certificate.pem", "account.json"] {
            let m = std::fs::metadata(dir.join(f)).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o600, "{f}");
        }
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    for p in [
        "/swiftly/v1/admin/outside",
        "/swiftly/v1/admin/support-bundle",
        "/swiftly/v1/admin/log",
    ] {
        let t =
            w.c.get(w.at(p))
                .bearer_auth(&w.token)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
        assert!(!t.contains(&key) && !t.contains("PRIVATE KEY"), "{p}");
    }

    // Off again: the port is closed, and nothing of it is left in the answers.
    w.call("PUT", "", json!({"tls": "proxy"})).await;
    let t = Instant::now();
    while tokio::net::TcpStream::connect(here).await.is_ok() {
        assert!(t.elapsed() < Duration::from_secs(15), "the port stays open");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = w.stop.send(true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_check_is_not_repeated_for_ever_and_an_old_certificate_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let here: SocketAddr = ([127, 0, 0, 1], port).into();
    let (acme, root) = acme(here, tmp.path()).await;
    let mut cfg = config(&tmp, port);
    cfg.acme_url = Some(format!("{}/dir", acme.base));
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, here).await;

    // A certificate that is nearly over.
    *acme.days.lock().unwrap() = (80, 10);
    w.call(
        "PUT",
        "",
        json!({"domain": DOMAIN, "tls": "own", "acceptTerms": true}),
    )
    .await;
    let first = w.until("green", |v| v["state"] == "ok").await["validUntil"].clone();
    assert_eq!(acme.orders.load(Ordering::SeqCst), 1);

    // The next one names somebody else: it is not taken.
    *acme.days.lock().unwrap() = (1, 89);
    *acme.mood.lock().unwrap() = Mood::WrongName;
    w.call("POST", "/check", Value::Null).await;
    let v = w.until("a second try", |v| v["nextTry"].is_i64()).await;
    assert_eq!(
        (&v["validUntil"], &v["state"]),
        (&first, &json!("ok")),
        "{v}"
    );
    let r = visitor(&root, here)
        .get(format!("https://{DOMAIN}/health"))
        .send()
        .await;
    assert_eq!(
        r.unwrap().status(),
        StatusCode::OK,
        "the old one still works"
    );

    // Then nobody is reached. However often somebody presses: three questions an hour.
    *acme.mood.lock().unwrap() = Mood::Unreachable;
    for _ in 0..6 {
        w.call("POST", "/check", Value::Null).await;
    }
    assert_eq!(acme.orders.load(Ordering::SeqCst), 3);
    assert_eq!(
        acme.accounts.load(Ordering::SeqCst),
        1,
        "one account for all"
    );
    let v = w.until("still green", |v| v["state"] == "ok").await;
    assert_eq!(v["validUntil"], first);

    // Another name starts with the same limit, and says so.
    w.call("PUT", "", json!({"domain": "films.example.org"}))
        .await;
    let v = w.until("the limit", |v| v["state"] == "wrong").await;
    assert_eq!(v["reason"], "acme_limit", "{v}");
    assert!(v["nextTry"].as_i64().is_some());
    assert_eq!(acme.orders.load(Ordering::SeqCst), 3);
    let _ = w.stop.send(true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_domain_changed_while_the_certificate_is_made_gets_its_own() {
    const OTHER: &str = "films.example.org";
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let here: SocketAddr = ([127, 0, 0, 1], port).into();
    let (acme, root) = acme(here, tmp.path()).await;
    let mut cfg = config(&tmp, port);
    cfg.acme_url = Some(format!("{}/dir", acme.base));
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, here).await;
    *acme.mood.lock().unwrap() = Mood::Slow;
    w.call(
        "PUT",
        "",
        json!({"domain": DOMAIN, "tls": "own", "acceptTerms": true}),
    )
    .await;
    let t = Instant::now();
    while acme.held.load(Ordering::SeqCst) == 0 {
        assert!(t.elapsed() < Duration::from_secs(40), "no order came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.call("PUT", "", json!({"domain": OTHER})).await;
    *acme.mood.lock().unwrap() = Mood::Good;
    w.until("green for the new name", |v| {
        v["state"] == "ok" && v["domain"] == OTHER && v["validUntil"].is_i64()
    })
    .await;
    assert_eq!(acme.orders.load(Ordering::SeqCst), 2);
    let pem = std::fs::read(&root).unwrap();
    let r = reqwest::Client::builder()
        .resolve(OTHER, here)
        .tls_certs_only([reqwest::Certificate::from_pem(&pem).unwrap()])
        .build()
        .unwrap()
        .get(format!("https://{OTHER}/health"))
        .send()
        .await;
    assert_eq!(r.unwrap().status(), StatusCode::OK);
    let _ = w.stop.send(true);
}

/// The password limit counts the address that came in by the own HTTPS port, not the one in a header.
#[tokio::test(flavor = "multi_thread")]
async fn invented_addresses_do_not_dodge_the_password_limit_over_https() {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let here: SocketAddr = ([127, 0, 0, 1], port).into();
    let (acme, root) = acme(here, tmp.path()).await;
    let mut cfg = config(&tmp, port);
    cfg.acme_url = Some(format!("{}/dir", acme.base));
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, here).await;
    w.call(
        "PUT",
        "",
        json!({"domain": DOMAIN, "tls": "own", "acceptTerms": true}),
    )
    .await;
    w.until("green", |v| v["state"] == "ok").await;
    // The gateway the router's visitors come by, trusted as with the button.
    w.app
        .core
        .as_ref()
        .unwrap()
        .confirm_proxies(&["192.168.77.1".parse().unwrap()]);
    let c = visitor(&root, here);
    for (peer, name) in [("127.0.0.1", "nobody"), ("192.168.77.1", "somebody")] {
        let mut stopped = false;
        for i in 0..60 {
            let r = c
                .post(format!("https://{DOMAIN}/swiftly/v1/auth/login"))
                .header("x-test-peer", peer)
                .header("x-forwarded-for", format!("203.0.113.{i}"))
                .json(&json!({"username": format!("{name}{i}"), "password": "no", "deviceId": "x"}))
                .send()
                .await
                .unwrap();
            stopped |= r.status() == StatusCode::TOO_MANY_REQUESTS;
        }
        assert!(stopped, "{peer}");
    }
    let _ = w.stop.send(true);
}

/// Every limit that counts addresses takes the one of the connection on the own HTTPS port, also where that
/// address is trusted: a router, Docker, or a gateway confirmed with the button.
#[tokio::test(flavor = "multi_thread")]
async fn no_limit_on_the_own_port_believes_an_address_in_a_header() {
    use engine_server::admit::Door;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let here: SocketAddr = ([127, 0, 0, 1], port).into();
    let (acme, root) = acme(here, tmp.path()).await;
    let mut cfg = config(&tmp, port);
    cfg.acme_url = Some(format!("{}/dir", acme.base));
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, here).await;
    w.call(
        "PUT",
        "",
        json!({"domain": DOMAIN, "tls": "own", "acceptTerms": true}),
    )
    .await;
    w.until("green", |v| v["state"] == "ok").await;
    let core = w.app.core.clone().unwrap();
    core.confirm_proxies(&["172.18.0.1".parse().unwrap()]);

    // Who gets room, and whose body may take its time.
    let door = std::sync::OnceLock::from(core.clone());
    for peer in ["127.0.0.1", "172.18.0.1"] {
        for (h, v) in [
            ("x-forwarded-for", "192.168.1.20"),
            ("forwarded", "for=192.168.1.20"),
        ] {
            let ask = |tls: bool| {
                let at: SocketAddr = format!("{peer}:4000").parse().unwrap();
                let mut r = Request::builder().header(h, v).body(()).unwrap();
                r.extensions_mut().insert(ConnectInfo(at));
                if tls {
                    r.extensions_mut().insert(engine_auth::OverTls);
                }
                let (parts, ()) = r.into_parts();
                (
                    door.visitor(&parts),
                    engine_api_jellyfin::extract::client_addr(&parts, &core).ip,
                )
            };
            let real: std::net::IpAddr = peer.parse().unwrap();
            assert_eq!(ask(true), ((real, false), real), "{peer} {h}");
            let named: std::net::IpAddr = "192.168.1.20".parse().unwrap();
            assert_eq!(ask(false).1, named, "a proxy on the usual port is believed");
        }
    }

    // The same through the port itself: only at home a body may take for ever.
    let tcp = tokio::net::TcpStream::connect(here).await.unwrap();
    let mut slow = tokio_rustls::TlsConnector::from(Arc::new(client_config()))
        .connect(ServerName::try_from(DOMAIN).unwrap(), tcp)
        .await
        .unwrap();
    let head = format!(
        "POST /Users/AuthenticateByName HTTP/1.1\r\nhost: {DOMAIN}\r\ncontent-type: application/json\r\nx-forwarded-for: 192.168.1.20\r\nconnection: close\r\ncontent-length: 60\r\n\r\n{{"
    );
    slow.write_all(head.as_bytes()).await.unwrap();
    slow.flush().await.unwrap();
    let mut out = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(8), slow.read_to_end(&mut out)).await;
    assert!(end.is_ok(), "taken for somebody at home");

    // The address somebody signed in from is remembered as it is, so nobody can claim it later.
    let c = visitor(&root, here);
    let r = c
        .post(format!("https://{DOMAIN}/swiftly/v1/auth/login"))
        .header("x-forwarded-for", "203.0.113.77")
        .json(&json!({"username": "alice", "password": "correct horse", "deviceId": "tv"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let store = w.app.store().unwrap();
    let alice = UserRepo::by_name(store, "alice").unwrap().unwrap().id;
    let known = |ip: &str| {
        engine_domain::DeviceRepo::known(store, alice, "another", ip, 0)
            .unwrap()
            .address
    };
    assert!(!known("203.0.113.77") && known("127.0.0.1"));

    // Wrong keys of a webhook.
    let mut stopped = false;
    for i in 0..100 {
        let r = c
            .post(format!("https://{DOMAIN}/swiftly/v1/hooks/radarr/wrong{i}"))
            .header("x-forwarded-for", format!("203.0.113.{i}"))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        stopped |= r.status() == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(stopped, "every webhook call came from somebody else");

    // Connections: a trusted address is one visitor here, not a proxy that brings many.
    drop(c);
    let mut held = Vec::new();
    for _ in 0..Limits::default().max_per_ip + 4 {
        held.push(tokio::net::TcpStream::connect(here).await.unwrap());
    }
    let mut last = held.pop().unwrap();
    let mut b = [0u8; 1];
    let r = tokio::time::timeout(Duration::from_secs(3), last.read(&mut b)).await;
    assert!(
        matches!(r, Ok(Ok(0) | Err(_))),
        "no limit for a trusted address"
    );
    let _ = w.stop.send(true);
}

#[tokio::test(flavor = "multi_thread")]
async fn own_certificate_files_are_checked_and_taken() {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let here: SocketAddr = ([127, 0, 0, 1], port).into();
    let ca = Ca::new();
    let root = tmp.path().join("root.pem");
    std::fs::write(&root, ca.cert.pem()).unwrap();
    let make = |name: &str, file: &str| {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .signed_by(&key, &ca.issuer)
            .unwrap();
        let (c, k) = (
            tmp.path().join(format!("{file}.crt")),
            tmp.path().join(format!("{file}.key")),
        );
        std::fs::write(&c, cert.pem()).unwrap();
        std::fs::write(&k, key.serialize_pem()).unwrap();
        (c.display().to_string(), k.display().to_string())
    };
    let (good, good_key) = make(DOMAIN, "good");
    let (other, other_key) = make("other.example.org", "other");
    let mut cfg = config(&tmp, port);
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, here).await;
    for (c, k, code) in [
        (&good, &other_key, "files_mismatch"),
        (&other, &other_key, "files_name"),
        (&good, &good, "files_no_key"),
        (&good_key, &good_key, "files_no_certificate"),
        (&"/nowhere".to_owned(), &good_key, "files_unreadable"),
    ] {
        let (st, v) = w
            .call(
                "PUT",
                "",
                json!({"domain": DOMAIN, "tls": "files", "certFile": c, "keyFile": k}),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{code}");
        assert!(v.to_string().contains(code), "{code}: {v}");
    }
    let (st, _) = w
        .call(
            "PUT",
            "",
            json!({"domain": DOMAIN, "tls": "files", "certFile": good, "keyFile": good_key}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    w.until("green", |v| v["state"] == "ok").await;
    let r = visitor(&root, here)
        .get(format!("https://{DOMAIN}/health"))
        .send()
        .await;
    assert_eq!(r.unwrap().status(), StatusCode::OK);
    let _ = w.stop.send(true);
}

/// Hands everything on as Caddy does: the address of the visitor last in `X-Forwarded-For`.
async fn proxy(ca: &Ca, to: SocketAddr, sits_at: &'static str, says_who: bool) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let http = reqwest::Client::new();
    let r = Router::new().route(
        "/{*path}",
        axum::routing::any(
            move |Path(path): Path<String>, // lint-security: allow SEC-26 only handed on to the server of the test
                  m: axum::http::Method,
                  h: HeaderMap,
                  b: Bytes| async move {
                let mut q = http.request(m, format!("http://{to}/{path}")).body(b);
                for (k, v) in &h {
                    if !["x-visitor", "x-forwarded-for", "x-forwarded-proto"].contains(&k.as_str())
                    {
                        q = q.header(k, v);
                    }
                }
                q = q.header("x-test-peer", sits_at);
                if says_who {
                    let who = h
                        .get("x-visitor")
                        .map_or("203.0.113.7", |v| v.to_str().unwrap());
                    q = q
                        .header("x-forwarded-for", who)
                        .header("x-forwarded-proto", "https");
                } else {
                    q = q.header("via", "1.1 quiet");
                }
                let r = q.send().await.unwrap();
                let mut out = Response::builder().status(r.status());
                for (k, v) in r.headers() {
                    out = out.header(k, v);
                }
                out.body(Body::from(r.bytes().await.unwrap())).unwrap()
            },
        ),
    );
    tokio::spawn(serve_on(
        l,
        r,
        Limits::default(),
        Arc::new(engine_server::admit::Plain),
        Some(ca.server(DOMAIN)),
        std::future::pending(),
    ));
    addr
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_in_front_from_empty_to_green() {
    const PROXY: &str = "192.168.77.5";
    let tmp = tempfile::tempdir().unwrap();
    let ca = Ca::new();
    let root = tmp.path().join("root.pem");
    std::fs::write(&root, ca.cert.pem()).unwrap();
    // The proxy has to know the port of the server, which the test knows only later.
    let (tx, rx) = tokio::sync::oneshot::channel::<SocketAddr>();
    let gate = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let inner = gate.local_addr().unwrap();
    tokio::spawn(async move {
        let to = rx.await.unwrap();
        loop {
            let (mut a, _) = gate.accept().await.unwrap();
            tokio::spawn(async move {
                let mut b = tokio::net::TcpStream::connect(to).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
            });
        }
    });
    let front = proxy(&ca, inner, PROXY, true).await;
    let mut cfg = config(&tmp, free_port());
    cfg.acme_root = Some(root.clone());
    let w = World::start(tmp, cfg, front).await;
    tx.send(w.http).unwrap();
    let store = w.app.store().unwrap();
    for (name, pw) in [("Lena", "lena123"), ("Tom", "a long good sentence")] {
        UserRepo::create(
            store,
            NewUser {
                name: name.into(),
                password_hash: Some(engine_auth::hash_password(pw).unwrap()),
                policy: engine_domain::Policy::default(),
                now: 1,
            },
        )
        .unwrap();
    }

    let (st, _) = w.call("PUT", "", json!({"domain": DOMAIN})).await;
    assert_eq!(st, StatusCode::OK);
    let v = w.until("reachable", |v| v["state"] == "ok").await;
    assert_eq!(v["proxy"], json!({"address": PROXY, "state": "new"}));
    assert_eq!(v["validUntil"], Value::Null);
    assert!(
        w.app.outside().unwrap().listens().is_none(),
        "no second port"
    );

    let c = visitor(&root, front);
    let wrong = |who: &'static str| {
        let r = c
            .post(format!("https://{DOMAIN}/swiftly/v1/auth/login"))
            .header("x-visitor", who)
            .json(&json!({"username": "Tom", "password": "no", "deviceId": "x"}));
        async move { r.send().await.unwrap().status() }
    };
    // Only the address the server met itself can be trusted, and no range.
    for other in ["192.168.77.6", "203.0.113.7"] {
        let (st, _) = w.call("POST", "/proxy", json!({"address": other})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = w
        .call("POST", "/proxy", json!({"address": "192.168.77.0/24"}))
        .await;
    assert!(st.is_client_error());
    let (st, v) = w.call("POST", "/proxy", json!({"address": PROXY})).await;
    assert_eq!(
        (st, &v["proxy"]["state"]),
        (StatusCode::OK, &json!("trusted"))
    );

    // At once, without a restart: who guesses passwords is stopped, the neighbour is not.
    let mut last = StatusCode::OK;
    for _ in 0..40 {
        last = wrong("203.0.113.50").await;
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(wrong("203.0.113.51").await, StatusCode::UNAUTHORIZED);
    // Another address that writes the header is still nobody.
    let names = |peer: &'static str, xff: &'static str| {
        let r =
            w.c.get(w.at("/Users/Public"))
                .header("x-test-peer", peer)
                .header("x-forwarded-for", xff);
        async move { body(r.send().await.unwrap()).await }
    };
    assert_eq!(names("192.168.77.6", "192.168.77.9").await, json!([]));
    assert_eq!(names(PROXY, "203.0.113.7").await, json!([]));
    assert_ne!(
        names(PROXY, "192.168.77.9").await,
        json!([]),
        "home through the proxy"
    );

    let r = c
        .post(format!("https://{DOMAIN}/swiftly/v1/auth/login"))
        .header("x-swiftly-session", "cookie")
        .json(&json!({"username": "alice", "password": "correct horse", "deviceId": "x"}))
        .send()
        .await
        .unwrap();
    assert!(
        r.headers()
            .get_all("set-cookie")
            .iter()
            .all(|c| c.to_str().unwrap().contains("; Secure"))
    );

    // The administrator hears whose password everybody would try.
    let v = w
        .until("the weak password", |v| v["weak"] != json!([]))
        .await;
    assert_eq!(v["weak"][0]["name"], "Lena");
    assert_eq!(v["weak"].as_array().unwrap().len(), 1);

    // Taken back at once, too.
    let r =
        w.c.delete(w.at("/swiftly/v1/admin/outside/proxy"))
            .bearer_auth(&w.token)
            .json(&json!({"address": PROXY}))
            .send()
            .await
            .unwrap();
    assert_eq!(body(r).await["trusted"], json!([]));
    assert_eq!(names(PROXY, "192.168.77.9").await, json!([]));
    // Nobody can ask in the name of the server.
    let r =
        w.c.get(w.at("/swiftly/v1/outside/probe/abc"))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let _ = w.stop.send(true);
}
