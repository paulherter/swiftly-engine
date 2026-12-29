//! Proxy mode against a fake Seerr over real HTTP: one mapped account per user, the impersonation
//! headers, no key or cookie leaking either way, and the failure modes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request as AxReq, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use engine_api_seerr::{TestPeer, Upstream};
use engine_core::{Core, CoreConfig, Repos};
use engine_db::Store;
use engine_domain::requests::SeerrUserRepo;
use engine_domain::{Event, EventSink, Id, NewUser, Policy, UserRepo};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::{Requests, RequestsConfig};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const KEY: &str = "seerr-secret-key-abcdef";

struct NoSink;
impl EventSink for NoSink {
    fn emit(&self, _: Event) {}
}

#[derive(Clone, Debug)]
struct Seen {
    method: Method,
    uri: String,
    key: Option<String>,
    user: Option<String>,
    cookie: bool,
    auth: bool,
}

#[derive(Default)]
struct FakeState {
    users: Vec<Value>,
    seen: Vec<Seen>,
    creates: u32,
    /// Seerr runs against a media server and imports users by id.
    import: bool,
}

type Shared = Arc<Mutex<FakeState>>;

async fn fake(State(st): State<Shared>, req: AxReq) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let h = |n: &str| {
        parts
            .headers
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let path = parts.uri.path().to_owned();
    let mut g = st.lock().unwrap();
    g.seen.push(Seen {
        method: parts.method.clone(),
        uri: path.clone(),
        key: h("x-api-key"),
        user: h("x-api-user"),
        cookie: parts.headers.contains_key(header::COOKIE),
        auth: parts.headers.contains_key(header::AUTHORIZATION),
    });
    let authed = h("x-api-key").as_deref() == Some(KEY);
    let acting = h("x-api-user").and_then(|u| u.parse::<i64>().ok());
    let json = |s: StatusCode, v: Value| (s, axum::Json(v)).into_response();
    match (parts.method.as_str(), path.as_str()) {
        ("GET", "/api/v1/settings/public") => json(StatusCode::OK, json!({"initialized": true})),
        _ if !authed => json(StatusCode::FORBIDDEN, json!({"message": "no key"})),
        ("GET", "/api/v1/user") => {
            let all = g.users.clone();
            json(
                StatusCode::OK,
                json!({"pageInfo": {"results": all.len()}, "results": all}),
            )
        }
        ("POST", "/api/v1/user/import-from-jellyfin") if g.import => {
            let b: Value = serde_json::from_slice(&bytes).unwrap();
            g.creates += 1;
            let id = i64::try_from(g.users.len()).unwrap() + 1;
            let u = json!({"id": id, "email": "imported@x", "jellyfinUserId": b["jellyfinUserIds"][0], "permissions": 32});
            g.users.push(u.clone());
            json(StatusCode::CREATED, json!([u]))
        }
        ("POST", "/api/v1/user") if !g.import => {
            let b: Value = serde_json::from_slice(&bytes).unwrap();
            let email = b["email"].as_str().unwrap().to_owned();
            if g.users.iter().any(|u| u["email"] == json!(email)) {
                return json(StatusCode::CONFLICT, json!({"message": "exists"}));
            }
            g.creates += 1;
            let id = i64::try_from(g.users.len()).unwrap() + 1;
            let u = json!({"id": id, "email": email, "username": b["username"], "permissions": 32});
            g.users.push(u.clone());
            json(StatusCode::CREATED, u)
        }
        ("GET", "/api/v1/auth/me") => {
            match g
                .users
                .iter()
                .find(|u| Some(u["id"].as_i64().unwrap()) == acting)
            {
                Some(u) => json(StatusCode::OK, u.clone()),
                None => json(StatusCode::FORBIDDEN, json!({"message": "unknown user"})),
            }
        }
        ("GET", "/api/v1/request") => {
            let mut r = json(StatusCode::OK, json!({"results": [], "as": acting}));
            // A hostile or buggy upstream: cookies and redirects must not reach the player.
            r.headers_mut()
                .insert(header::SET_COOKIE, "evil=1".parse().unwrap());
            r
        }
        ("POST", "/api/v1/request") => json(
            StatusCode::CREATED,
            json!({"echo": String::from_utf8_lossy(&bytes), "as": acting}),
        ),
        ("GET", "/api/v1/movie/680") => json(StatusCode::OK, movie("Pulp Fiction", "R", "16")),
        ("GET", "/api/v1/movie/862") => json(StatusCode::OK, movie("Toy Story", "G", "0")),
        ("GET", "/api/v1/movie/999") => json(StatusCode::OK, movie("Unrated", "", "")),
        ("GET", "/api/v1/search") => json(
            StatusCode::OK,
            json!({"page": 1, "totalPages": 3, "totalResults": 60, "results": [
                {"id": 680, "mediaType": "movie"},
                {"id": 862, "mediaType": "movie"},
                {"id": 999, "mediaType": "movie"},
                {"id": 5, "mediaType": "person"},
            ]}),
        ),
        ("GET", "/api/v1/request/7") => json(
            StatusCode::OK,
            json!({"id": 7, "type": "movie", "media": {"tmdbId": 680}}),
        ),
        ("POST", "/api/v1/watchlist") => json(StatusCode::CREATED, json!({})),
        ("GET", "/api/v1/discover/watchlist") => json(
            StatusCode::OK,
            json!({"totalResults": 2, "results": [
                {"tmdbId": 680, "mediaType": "movie"},
                {"tmdbId": 862, "mediaType": "movie"},
            ]}),
        ),
        ("GET", "/api/v1/redirect") => {
            let mut r = StatusCode::FOUND.into_response();
            r.headers_mut()
                .insert(header::LOCATION, "http://169.254.169.254/".parse().unwrap());
            r
        }
        ("GET", "/api/v1/huge") => Response::new(Body::from(vec![b'x'; 17 * 1024 * 1024])),
        _ => json(StatusCode::NOT_FOUND, json!({"message": "nope"})),
    }
}

/// A Seerr movie answer with the German and the US certification.
fn movie(title: &str, us: &str, de: &str) -> Value {
    json!({"title": title, "releaseDate": "1994-10-14", "releases": {"results": [
        {"iso_3166_1": "US", "release_dates": [{"certification": us}]},
        {"iso_3166_1": "DE", "release_dates": [{"certification": de}]},
    ]}})
}

async fn start_fake(users: Vec<Value>) -> (String, Shared, tokio::task::JoinHandle<()>) {
    let st: Shared = Arc::new(Mutex::new(FakeState {
        users,
        ..Default::default()
    }));
    let app = Router::new()
        .fallback(any(fake))
        .with_state(Arc::clone(&st));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let h = tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    (url, st, h)
}

struct Rig {
    app: Router,
    store: Store,
}

fn rig(url: &str, key: &str) -> Rig {
    let store = Store::new();
    let core = Core::new(
        Repos::from_one(store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    );
    core.create_first_admin("admin", "password-1").unwrap();
    for n in ["kid", "Kid!"] {
        UserRepo::create(
            &store,
            NewUser {
                name: n.into(),
                password_hash: Some(engine_auth::hash_password("kid-pass-123").unwrap()),
                policy: Policy::default(),
                now: 0,
            },
        )
        .unwrap();
    }
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_700_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: None,
    });
    let up = Upstream::new(
        url,
        key,
        Arc::new(store.clone()),
        Arc::new(|| 1_700_000_000_000),
    )
    .map(Arc::new)
    .ok();
    Rig {
        app: engine_api_seerr::router_with(core, svc, up),
        store,
    }
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, String) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let mut req = match body {
        Some(j) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(j.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    req.extensions_mut()
        .insert(TestPeer(IpAddr::from([127, 0, 0, 1])));
    let res = app.clone().oneshot(req).await.unwrap();
    let (s, h) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (s, h, String::from_utf8_lossy(&bytes).into_owned())
}
use axum::http::Request;

async fn login(app: &Router, name: &str, pw: &str) -> (String, Value) {
    let (s, h, body) = call(
        app,
        "POST",
        "/auth/jellyfin",
        None,
        Some(json!({"username": name, "password": pw})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let sc = h.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    (
        sc.split(';').next().unwrap().to_owned(),
        serde_json::from_str(&body).unwrap(),
    )
}

fn user_id(store: &Store, name: &str) -> Id {
    engine_domain::UserRepo::by_name(store, name)
        .unwrap()
        .unwrap()
        .id
}

#[tokio::test]
async fn first_login_creates_one_account_and_the_second_reuses_it() {
    let (url, st, _srv) = start_fake(vec![
        json!({"id": 1, "email": "root@x", "username": "root"}),
    ])
    .await;
    let r = rig(&url, KEY);
    let (cookie, me) = login(&r.app, "kid", "kid-pass-123").await;
    assert_eq!(me["id"], 2);
    assert!(!cookie.contains(KEY));
    assert_eq!(st.lock().unwrap().creates, 1);
    // A second sign-in and a plain call reuse the stored mapping.
    let (_c2, me2) = login(&r.app, "kid", "kid-pass-123").await;
    assert_eq!(me2["id"], 2);
    let (s, _, _) = call(&r.app, "GET", "/auth/me", Some(&cookie), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(st.lock().unwrap().creates, 1, "no second Seerr account");
    // The mapping is in the table, keyed by the server.
    let kid = user_id(&r.store, "kid");
    let up = Upstream::new(&url, KEY, Arc::new(r.store.clone()), Arc::new(|| 0)).unwrap();
    assert_eq!(
        SeerrUserRepo::get(&r.store, kid, up.server_hash()).unwrap(),
        Some(2)
    );
    assert_eq!(
        SeerrUserRepo::get(&r.store, kid, "other-server").unwrap(),
        None
    );
    // Another engine user whose name cleans up alike gets its own account.
    let (_c, other) = login(&r.app, "Kid!", "kid-pass-123").await;
    assert_ne!(other["id"], 2);
    assert_eq!(st.lock().unwrap().creates, 2);
}

#[tokio::test]
async fn an_existing_account_is_found_by_its_address_not_created() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let kid = user_id(&r.store, "kid");
    // The address the engine would make; a lost mapping table finds the account again.
    let (_c, me) = login(&r.app, "kid", "kid-pass-123").await;
    let email = st
        .lock()
        .unwrap()
        .users
        .iter()
        .find(|u| u["id"] == me["id"])
        .unwrap()["email"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(email.ends_with("@swiftly.local"));
    SeerrUserRepo::delete(
        &r.store,
        kid,
        Upstream::new(&url, KEY, Arc::new(r.store.clone()), Arc::new(|| 0))
            .unwrap()
            .server_hash(),
    )
    .unwrap();
    let (_c, again) = login(&r.app, "kid", "kid-pass-123").await;
    assert_eq!(again["id"], me["id"]);
    assert_eq!(st.lock().unwrap().creates, 1);
}

#[tokio::test]
async fn a_jellyfin_id_match_maps_to_the_existing_account() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let admin = user_id(&r.store, "admin");
    let dashed = {
        let h = admin.to_string();
        format!(
            "{}-{}-{}-{}-{}",
            &h[..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..]
        )
    };
    st.lock()
        .unwrap()
        .users
        .push(json!({"id": 1, "email": "root@x", "jellyfinUserId": dashed.to_uppercase()}));
    st.lock().unwrap().users.remove(0);
    let (_c, me) = login(&r.app, "admin", "password-1").await;
    assert_eq!(
        me["id"], 1,
        "the Seerr admin account, found by the Jellyfin id"
    );
    assert_eq!(st.lock().unwrap().creates, 0);
}

#[tokio::test]
async fn an_old_jellyfin_id_kept_as_alias_maps_to_the_existing_account() {
    // Seerr knows the person by the id they had in Jellyfin before the import.
    let old = "0123456789abcdef0123456789abcdef";
    let (url, st, _srv) = start_fake(vec![
        json!({"id": 1, "email": "root@x"}),
        json!({"id": 7, "email": "someone@else", "jellyfinUserId": old}),
    ])
    .await;
    let r = rig(&url, KEY);
    let kid = user_id(&r.store, "kid");
    let (_c, first) = login(&r.app, "kid", "kid-pass-123").await;
    assert_ne!(first["id"], 7, "no alias yet: a new account is made");
    SeerrUserRepo::delete(
        &r.store,
        kid,
        Upstream::new(&url, KEY, Arc::new(r.store.clone()), Arc::new(|| 0))
            .unwrap()
            .server_hash(),
    )
    .unwrap();
    assert!(UserRepo::add_alias(&r.store, kid, Id::from_hex(old).unwrap(), "jellyfin", 1).unwrap());
    let (_c, me) = login(&r.app, "kid", "kid-pass-123").await;
    assert_eq!(me["id"], 7, "found by the old Jellyfin id");
    assert_eq!(
        st.lock().unwrap().creates,
        1,
        "only the first, alias-less login created one"
    );
}

#[tokio::test]
async fn calls_carry_the_key_and_the_mapped_user_and_nothing_else_leaks() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let (cookie, me) = login(&r.app, "kid", "kid-pass-123").await;
    let id = me["id"].as_i64().unwrap();
    let (s, h, body) = call(&r.app, "GET", "/request?take=5", Some(&cookie), None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["as"], id);
    assert!(h.get(header::SET_COOKIE).is_none(), "no cookie from Seerr");
    assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
    let (s, _, body) = call(
        &r.app,
        "POST",
        "/request",
        Some(&cookie),
        Some(json!({"mediaId": 603})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(
        body.contains("603") && body.contains(&format!("\"as\":{id}")),
        "{body}"
    );
    let seen = st.lock().unwrap().seen.clone();
    let last = seen
        .iter()
        .rev()
        .find(|s| s.uri == "/api/v1/request" && s.method == Method::POST)
        .unwrap();
    assert_eq!(last.key.as_deref(), Some(KEY));
    assert_eq!(last.user.as_deref(), Some(id.to_string().as_str()));
    assert!(
        seen.iter().all(|s| !s.cookie && !s.auth),
        "player cookie or token never forwarded"
    );
    // The key is in no answer the player got.
    for text in [&body, &cookie] {
        assert!(!text.contains(KEY));
    }
    // An unsigned call never reaches Seerr.
    let before = st.lock().unwrap().seen.len();
    let (s, _, _) = call(&r.app, "GET", "/request", None, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(st.lock().unwrap().seen.len(), before);
    // A forged impersonation header from the player is dropped.
    let mut req = Request::builder()
        .uri("/request")
        .header(header::COOKIE, &cookie)
        .header("x-api-user", "1")
        .header("x-api-key", "guess")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(TestPeer(IpAddr::from([127, 0, 0, 1])));
    let res = r.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let seen = st.lock().unwrap().seen.clone();
    let l = seen.last().unwrap();
    assert_eq!(l.key.as_deref(), Some(KEY));
    assert_eq!(l.user.as_deref(), Some(id.to_string().as_str()));
}

#[tokio::test]
async fn public_settings_go_without_credentials_and_auth_paths_stay_home() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let (s, _, _) = call(&r.app, "GET", "/settings/public", None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(st.lock().unwrap().seen[0].key.is_none());
    let (cookie, _) = login(&r.app, "kid", "kid-pass-123").await;
    let before = st.lock().unwrap().seen.len();
    for p in [
        "/auth/plex",
        "/auth/reset-password",
        "/request/../user",
        "/a%2fb",
    ] {
        let (s, _, _) = call(&r.app, "GET", p, Some(&cookie), None).await;
        assert!(
            s == StatusCode::NOT_FOUND || s == StatusCode::BAD_REQUEST,
            "{p} {s}"
        );
    }
    assert_eq!(st.lock().unwrap().seen.len(), before);
}

#[tokio::test]
async fn redirects_and_huge_answers_are_refused() {
    let (url, _st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let (cookie, _) = login(&r.app, "kid", "kid-pass-123").await;
    let (s, h, _) = call(&r.app, "GET", "/redirect", Some(&cookie), None).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(h.get(header::LOCATION).is_none());
    let (s, _, _) = call(&r.app, "GET", "/huge", Some(&cookie), None).await;
    // The body is cut at the limit; the status may already be sent, but the full 17 MB never is.
    let _ = s;
    let res = {
        let mut req = Request::builder()
            .uri("/huge")
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(TestPeer(IpAddr::from([127, 0, 0, 1])));
        r.app.clone().oneshot(req).await.unwrap()
    };
    let got = res.into_body().collect().await;
    assert!(got.is_err() || got.unwrap().to_bytes().len() <= 16 * 1024 * 1024);
}

#[tokio::test]
async fn seerr_down_is_a_clear_error_and_login_leaves_no_session() {
    // A port nothing listens on.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let r = rig(&url, KEY);
    let (s, h, body) = call(
        &r.app,
        "POST",
        "/auth/jellyfin",
        None,
        Some(json!({"username": "kid", "password": "kid-pass-123"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{body}");
    assert!(body.contains("does not answer") && !body.contains(KEY) && !body.contains("127.0.0.1"));
    assert!(h.get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn a_wrong_key_is_an_error_not_a_login() {
    let (url, _st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, "wrong-key");
    let (s, _, body) = call(
        &r.app,
        "POST",
        "/auth/local",
        None,
        Some(json!({"username": "kid", "password": "kid-pass-123"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{body}");
    assert!(!body.contains("wrong-key"));
}

#[tokio::test]
async fn a_vanished_seerr_account_is_made_again() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let (cookie, me) = login(&r.app, "kid", "kid-pass-123").await;
    // The account is deleted in Seerr.
    st.lock().unwrap().users.retain(|u| u["id"] != me["id"]);
    let (s, _, body) = call(&r.app, "GET", "/auth/me", Some(&cookie), None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(st.lock().unwrap().creates, 2);
}

#[test]
fn bad_config_is_refused_and_the_key_is_not_printed() {
    let store = Store::new();
    let mk =
        |u: &str, k: &str| Upstream::new(u, k, Arc::new(store.clone()), Arc::new(|| 0)).map(|_| ());
    assert!(mk("http://169.254.169.254/", KEY).is_err());
    assert!(mk("ftp://x/", KEY).is_err());
    assert!(mk("http://u:p@10.0.0.2/", KEY).is_err());
    assert!(mk("http://10.0.0.2:5055", "").is_err());
    assert!(mk("http://10.0.0.2:5055", "bad\nkey").is_err());
    assert!(mk("http://10.0.0.2:5055", KEY).is_ok());
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

#[tokio::test]
async fn the_key_is_in_no_log_line_even_when_seerr_fails() {
    let cap = Capture::default();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(cap.clone())
        .finish();
    let _g = tracing::subscriber::set_default(sub);
    let (url, _st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    let (cookie, _) = login(&r.app, "kid", "kid-pass-123").await;
    let _ = call(&r.app, "GET", "/request", Some(&cookie), None).await;
    let _ = call(&r.app, "GET", "/redirect", Some(&cookie), None).await;
    let dead = rig("http://127.0.0.1:9", KEY);
    let _ = call(
        &dead.app,
        "POST",
        "/auth/local",
        None,
        Some(json!({"username": "kid", "password": "kid-pass-123"})),
    )
    .await;
    let logged = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
    assert!(!logged.contains(KEY), "key in log");
}

#[tokio::test]
async fn with_a_media_server_seerr_imports_the_user_by_id_and_finds_it_again() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    st.lock().unwrap().import = true;
    let r = rig(&url, KEY);
    let (_c, me) = login(&r.app, "kid", "kid-pass-123").await;
    assert_eq!(me["id"], 2);
    let kid = user_id(&r.store, "kid");
    let up = Upstream::new(&url, KEY, Arc::new(r.store.clone()), Arc::new(|| 0)).unwrap();
    SeerrUserRepo::delete(&r.store, kid, up.server_hash()).unwrap();
    let (_c, again) = login(&r.app, "kid", "kid-pass-123").await;
    assert_eq!(again["id"], 2, "found by its Jellyfin id");
    assert_eq!(st.lock().unwrap().creates, 1);
}

fn limit(store: &Store, name: &str, max: &str) {
    let id = user_id(store, name);
    engine_domain::UserRepo::set_policy(
        store,
        id,
        Policy {
            parental_rating: Some(max.into()),
            ..Policy::default()
        },
    )
    .unwrap();
}

#[tokio::test]
async fn a_user_with_an_age_limit_cannot_request_or_read_a_title_above_it() {
    let (url, st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    limit(&r.store, "kid", "6");
    let (kid, _) = login(&r.app, "kid", "kid-pass-123").await;
    let (admin, _) = login(&r.app, "admin", "password-1").await;
    let post = |id: i64| json!({"mediaType": "movie", "mediaId": id});

    let (s, _, body) = call(&r.app, "POST", "/request", Some(&kid), Some(post(680))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("age limit"), "clear text: {body}");
    let sent_to_seerr = |st: &Shared| {
        st.lock()
            .unwrap()
            .seen
            .iter()
            .any(|x| x.method == Method::POST && x.uri == "/api/v1/request")
    };
    assert!(!sent_to_seerr(&st), "a blocked request never reaches Seerr");
    // An unrated title is blocked like in the library; a child-safe one goes through.
    let (s, _, _) = call(&r.app, "POST", "/request", Some(&kid), Some(post(999))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(&r.app, "POST", "/request", Some(&kid), Some(post(862))).await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(sent_to_seerr(&st));

    // Details of the blocked title are not served.
    let (s, _, _) = call(&r.app, "GET", "/movie/680", Some(&kid), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(&r.app, "GET", "/movie/862", Some(&kid), None).await;
    assert_eq!(s, StatusCode::OK);

    // Search keeps the child-safe title and the person, drops the rest.
    let (s, _, body) = call(&r.app, "GET", "/search?query=x", Some(&kid), None).await;
    assert_eq!(s, StatusCode::OK);
    let ids: Vec<i64> = serde_json::from_str::<Value>(&body).unwrap()["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![862, 5]);

    // Someone without a limit sees everything.
    let (s, _, _) = call(&r.app, "GET", "/movie/680", Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, body) = call(&r.app, "GET", "/search?query=x", Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["results"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn the_age_rule_holds_for_odd_spellings_unknown_paths_totals_and_the_watchlist() {
    let (url, _st, _srv) = start_fake(vec![json!({"id": 1, "email": "root@x"})]).await;
    let r = rig(&url, KEY);
    limit(&r.store, "kid", "6");
    let (kid, _) = login(&r.app, "kid", "kid-pass-123").await;
    let (admin, _) = login(&r.app, "admin", "password-1").await;
    for path in [
        "/MOVIE/680",
        "/movie/680/",
        "//movie//680",
        "/Movie/680/recommendations",
    ] {
        let (s, _, b) = call(&r.app, "GET", path, Some(&kid), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{path}: {b}");
    }
    // Percent-encoding is refused; a path nobody knows under a title area is refused.
    let (s, _, _) = call(&r.app, "GET", "/movie/%36%38%30", Some(&kid), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = call(&r.app, "GET", "/discover/unknown-list", Some(&kid), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(&r.app, "GET", "/discover/unknown-list", Some(&admin), None).await;
    assert_ne!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(
        &r.app,
        "POST",
        "/Request/",
        Some(&kid),
        Some(json!({"mediaType": "movie", "mediaId": 680})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // The totals describe what is shown.
    let (_, _, body) = call(&r.app, "GET", "/search?query=x", Some(&kid), None).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (v["totalResults"].clone(), v["totalPages"].clone()),
        (json!(2), json!(1))
    );

    // Watchlist: the add is checked, the list is filtered, and so is one request's title.
    let add = |id: i64| Some(json!({"tmdbId": id, "mediaType": "movie"}));
    let (s, _, _) = call(&r.app, "POST", "/watchlist", Some(&kid), add(680)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(&r.app, "POST", "/watchlist", Some(&kid), add(862)).await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, _, body) = call(&r.app, "GET", "/discover/watchlist", Some(&kid), None).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert_eq!(v["totalResults"], 1);
    let (s, _, _) = call(&r.app, "GET", "/request/7", Some(&kid), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(&r.app, "GET", "/request/7", Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
}
