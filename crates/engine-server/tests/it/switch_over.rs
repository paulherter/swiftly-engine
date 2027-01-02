//! The day of the switch, seen from the apps: a Jellyfin 10.11 folder is taken over by a fresh server, and a
//! device that was signed in on the old one goes on with its old token, its old person id and the old
//! server id. Nobody types an address or a password again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_server::{App, Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PHONE: &str = "0123456789abcdef0123456789abcdef";
const TABLET: &str = "aaaabbbbccccddddeeeeffff00001111";
const FORGOTTEN: &str = "99998888777766665555444433332222";
const SONARR: &str = "deadbeefdeadbeefdeadbeefdeadbeef";
const ALICE: &str = "11111111-1111-4111-8111-111111111111";
const BOB: &str = "22222222-2222-4222-8222-222222222222";
const OLD_SERVER: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";

async fn call(r: &Router, m: Method, uri: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let mut b = Request::builder().method(m).uri(uri);
    if !token.is_empty() {
        let app = r#"MediaBrowser Client="Findroid", Device="Phone", DeviceId="p1", Version="1""#;
        b = b.header(
            "authorization",
            if uri.starts_with("/swiftly/") {
                format!("Bearer {token}")
            } else {
                format!(r#"{app}, Token="{token}""#)
            },
        );
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        b = b.header("content-type", "application/json");
        Body::from(body.to_string())
    };
    let res = r.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn touch(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"not a film").unwrap();
}

/// The data folder of a Jellyfin 10.11: its database, its id, who is signed in, one key.
fn old_server(dir: &Path) {
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let sql = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../engine-import/tests/fixtures/jellyfin-10.11.sql");
    let c = rusqlite::Connection::open(dir.join("data/jellyfin.db")).unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute_batch(&std::fs::read_to_string(sql).unwrap())
        .unwrap();
    let sign_in = |user: &str, token: &str, device: &str, ago: &str| {
        c.execute(
            "INSERT INTO Devices(UserId, AccessToken, AppName, AppVersion, DeviceName, DeviceId, IsActive, DateCreated, DateModified, DateLastActivity) \
             VALUES (?1, ?2, 'Findroid', '1', 'Phone', ?3, 1, '2026-01-01 10:00:00', '2026-01-01 10:00:00', datetime('now', ?4))",
            [user, token, device, ago],
        )
        .unwrap();
    };
    sign_in(ALICE, PHONE, "p1", "-1 days");
    sign_in(BOB, TABLET, "t1", "-3 days");
    sign_in(BOB, FORGOTTEN, "old", "-200 days");
    c.execute(
        "INSERT INTO ApiKeys(DateCreated, DateLastActivity, Name, AccessToken) VALUES ('2026-01-01 10:00:00', '2026-01-01 10:00:00', 'Sonarr', ?1)",
        [SONARR],
    )
    .unwrap();
    std::fs::write(dir.join("data/device.txt"), OLD_SERVER).unwrap();
}

async fn boot() -> (tempfile::TempDir, Config, App, String) {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    let media = r.join("media");
    touch(&media.join("Movies/Alpha Film (2020)/Alpha Film (2020).mkv"));
    touch(&media.join("Movies/Beta Film (2021)/Beta Film (2021).mkv"));
    touch(&media.join("Shows/Gamma Show (2019)/Season 01/Gamma Show S01E01.mkv"));
    touch(&media.join("Shows/Gamma Show (2019)/Season 01/Gamma Show S01E02.mkv"));
    old_server(&r.join("config/import/jellyfin"));
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: media,
        admin_user: Some("owner".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot_with_key(&cfg, default_scanner(), None);
    let (st, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/login",
        "",
        json!({"username": "owner", "password": "correct horse", "deviceId": "web",
               "deviceName": "Browser", "client": "Swiftly Web", "clientVersion": "1"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let owner = v["token"].as_str().unwrap().to_owned();
    (tmp, cfg, app, owner)
}

fn request(cfg: &Config, dry: bool) -> Value {
    let media = std::fs::canonicalize(&cfg.media_dir).unwrap();
    let db = cfg.config_dir.join("import/jellyfin/data/jellyfin.db");
    json!({"source": "jellyfin", "mode": "file", "dbFile": db,
        "pathMaps": [{"from": "/media", "to": media}], "dryRun": dry})
}

/// What the first-run setup does before the people come: the libraries of the old server.
async fn libraries(cfg: &Config, app: &App, owner: &str) {
    let (st, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/import/libraries",
        owner,
        request(cfg, false),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

async fn import(cfg: &Config, app: &App, owner: &str, dry: bool) -> Value {
    let body = request(cfg, dry);
    for _ in 0..200 {
        let (st, v) = call(
            &app.router,
            Method::POST,
            "/swiftly/v1/admin/import",
            owner,
            body.clone(),
        )
        .await;
        // The titles are still being read.
        if st == StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        }
        assert_eq!(st, StatusCode::OK, "{v}");
        return v;
    }
    panic!("the titles were never read");
}

fn names(v: &Value) -> Vec<String> {
    let mut l: Vec<String> = v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect();
    l.sort();
    l
}

fn same_id(v: &Value, id: &str) -> bool {
    v.as_str().unwrap().replace('-', "") == id.replace('-', "")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_device_goes_on_after_the_switch() {
    let (_tmp, cfg, app, owner) = boot().await;
    let r = &app.router;
    let get = |uri: String, token: &'static str| async move {
        call(r, Method::GET, &uri, token, Value::Null).await
    };
    assert_eq!(
        get("/Users/Me".into(), PHONE).await.0,
        StatusCode::UNAUTHORIZED
    );

    // The preview says it and writes nothing.
    let v = import(&cfg, &app, &owner, true).await;
    assert_eq!(
        (&v["devices"], &v["keys"], &v["same_server"]),
        (&json!(2), &json!(1), &json!(true)),
        "{v}"
    );
    assert_eq!(
        get("/Users/Me".into(), PHONE).await.0,
        StatusCode::UNAUTHORIZED
    );

    libraries(&cfg, &app, &owner).await;
    let done = import(&cfg, &app, &owner, false).await;

    // The same server, at once.
    let (_, info) = get("/System/Info/Public".into(), "").await;
    assert!(same_id(&info["Id"], OLD_SERVER), "{info}");

    // The phone goes on: its person, what runs, what was seen, its favourites, all under the old ids.
    let (st, me) = get("/Users/Me".into(), PHONE).await;
    assert_eq!((st, &me["Name"]), (StatusCode::OK, &json!("alice")));
    let (st, v) = get(format!("/Users/{ALICE}/Items/Resume"), PHONE).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(names(&v), ["Beta Film"], "{done}");
    let (st, v) = get(
        format!("/Users/{ALICE}/Items?Recursive=true&Filters=IsPlayed&IncludeItemTypes=Episode"),
        PHONE,
    )
    .await;
    assert_eq!((st, names(&v).len()), (StatusCode::OK, 1), "{v}");
    let (_, v) = get(
        format!("/Users/{BOB}/Items?Recursive=true&Filters=IsFavorite&IncludeItemTypes=Movie"),
        TABLET,
    )
    .await;
    assert_eq!(names(&v), ["Beta Film"]);

    // Somebody else's token is no way in to another person.
    let (st, _) = get(format!("/Users/{ALICE}/Items/Resume"), TABLET).await;
    assert_ne!(st, StatusCode::OK);
    // Idle for more than 90 days: out, like a sign-in of our own.
    assert_eq!(
        get("/Users/Me".into(), FORGOTTEN).await.0,
        StatusCode::UNAUTHORIZED
    );
    // Sonarr keeps its key.
    let (st, _) = get("/Library/VirtualFolders".into(), SONARR).await;
    assert_eq!(st, StatusCode::OK);

    // Signed out here stays signed out, also when the same folder is read again.
    let (st, _) = call(r, Method::POST, "/Sessions/Logout", TABLET, Value::Null).await;
    assert!(st.is_success());
    let v = import(&cfg, &app, &owner, false).await;
    assert!(v["devices"].is_null(), "{v}");
    assert_eq!(
        get("/Users/Me".into(), TABLET).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(get("/Users/Me".into(), PHONE).await.0, StatusCode::OK);

    // Nowhere in the database stands a token itself.
    let db = rusqlite::Connection::open(cfg.db_path()).unwrap();
    for t in [PHONE, TABLET, SONARR] {
        let n: i64 = db
            .query_row(
                "SELECT (SELECT count(*) FROM device WHERE token_hash = ?1) + (SELECT count(*) FROM api_key WHERE key_hash = ?1) \
                 + (SELECT count(*) FROM setting WHERE instr(value, ?1) > 0)",
                [t],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
    }
}

/// An app that signed in on the new server already knows it by its own id: that id stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_an_app_knows_keeps_its_id() {
    let (_tmp, cfg, app, owner) = boot().await;
    let (st, _) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/login",
        "",
        json!({"username": "owner", "password": "correct horse", "deviceId": "app",
               "deviceName": "Phone", "client": "Swiftly Player", "clientVersion": "1"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let v = import(&cfg, &app, &owner, false).await;
    assert!(v["same_server"].is_null());
    let (_, info) = call(
        &app.router,
        Method::GET,
        "/System/Info/Public",
        "",
        Value::Null,
    )
    .await;
    assert!(!same_id(&info["Id"], OLD_SERVER));
}

/// A Jellyfin that runs, as little of it as the move and a sign-in need. Counts the sign-ins it was asked about and the
/// ones it was told to forget.
async fn running_jellyfin() -> (String, std::sync::Arc<[std::sync::atomic::AtomicUsize; 2]>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let seen = std::sync::Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let count = std::sync::Arc::clone(&seen);
    let answer = move |req: Request<Body>| {
        let count = std::sync::Arc::clone(&count);
        async move {
            let path = req.uri().path().to_owned();
            let who = |id: &str, name: &str| json!({"Id": id, "Name": name, "Policy": {"EnableAllFolders": true}});
            let v = match path.as_str() {
                "/System/Info" | "/System/Info/Public" => {
                    json!({"Id": OLD_SERVER, "ServerName": "Old", "Version": "10.11.3", "ProductName": "Jellyfin Server"})
                }
                "/Users" => json!([who(ALICE, "alice"), who(BOB, "bob")]),
                "/Sessions/Logout" => {
                    count[1].fetch_add(1, Ordering::SeqCst);
                    Value::Null
                }
                "/Users/AuthenticateByName" => {
                    count[0].fetch_add(1, Ordering::SeqCst);
                    let body = req.into_body().collect().await.unwrap().to_bytes();
                    let b: Value = serde_json::from_slice(&body).unwrap();
                    match (b["Username"].as_str().unwrap(), b["Pw"].as_str().unwrap()) {
                        ("alice", "old-alice") => {
                            json!({"User": who(ALICE, "alice"), "AccessToken": "t"})
                        }
                        // Somebody else answers to the name by now.
                        ("bob", "old-bob") => {
                            json!({"User": who(ALICE, "bob"), "AccessToken": "t"})
                        }
                        _ => return (StatusCode::UNAUTHORIZED, axum::Json(Value::Null)),
                    }
                }
                _ => json!({"Items": [], "TotalRecordCount": 0}),
            };
            (StatusCode::OK, axum::Json(v))
        }
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(l, Router::new().fallback(answer))
            .await
            .unwrap();
    });
    (url, seen)
}

/// Read over its address a Jellyfin gives no passwords away. Everybody goes on with theirs all the same.
#[tokio::test(flavor = "multi_thread")]
async fn the_old_password_works_after_a_move_over_the_address() {
    use std::sync::atomic::Ordering;
    let (_tmp, _cfg, app, owner) = boot().await;
    let r = &app.router;
    let (url, seen) = running_jellyfin().await;
    let body =
        json!({"source": "jellyfin", "mode": "api", "url": url, "token": "k", "dryRun": false});
    let mut report = Value::Null;
    for _ in 0..200 {
        let (st, v) = call(
            r,
            Method::POST,
            "/swiftly/v1/admin/import",
            &owner,
            body.clone(),
        )
        .await;
        if st == StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        }
        assert_eq!(st, StatusCode::OK, "{v}");
        report = v;
        break;
    }
    assert_eq!(report["users"]["old_password"], true, "{report}");
    let sign_in = async |name: &str, password: &str, device: &str| {
        let body = json!({"username": name, "password": password, "deviceId": device,
            "deviceName": "Phone", "client": "App", "clientVersion": "1"});
        call(r, Method::POST, "/swiftly/v1/auth/login", "", body)
            .await
            .0
    };
    assert_eq!(
        sign_in("alice", "wrong", "p1").await,
        StatusCode::UNAUTHORIZED
    );
    // The old address may lead here by now: such a question is not passed on.
    let asked = seen[0].load(Ordering::SeqCst);
    assert_eq!(
        sign_in("alice", "old-alice", "swiftly-engine-move").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(seen[0].load(Ordering::SeqCst), asked);

    assert_eq!(sign_in("alice", "old-alice", "p1").await, StatusCode::OK);
    assert_eq!(seen[1].load(Ordering::SeqCst), 1, "signed out over there");
    // From now on the password is known here.
    let asked = seen[0].load(Ordering::SeqCst);
    assert_eq!(sign_in("alice", "old-alice", "p2").await, StatusCode::OK);
    assert_eq!(
        sign_in("alice", "wrong", "p2").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(seen[0].load(Ordering::SeqCst), asked);

    // An administrator takes the password away: the old one does not come back.
    let (_, people) = call(
        r,
        Method::GET,
        "/swiftly/v1/admin/users",
        &owner,
        Value::Null,
    )
    .await;
    let list = people["users"].as_array().or(people.as_array()).unwrap();
    let alice = list.iter().find(|u| u["name"] == "alice").unwrap();
    let store = app.store().unwrap();
    let id = engine_domain::Id::from_hex(alice["id"].as_str().unwrap()).unwrap();
    let provider = engine_domain::UserRepo::get(store, id).unwrap().unwrap();
    assert!(!provider.auth_provider.contains("moved"));
    engine_domain::UserRepo::set_password_hash(store, id, None).unwrap();
    assert_eq!(
        sign_in("alice", "old-alice", "p1").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(seen[0].load(Ordering::SeqCst), asked);

    // Right over there, but another account than the one that came over.
    assert_eq!(
        sign_in("bob", "old-bob", "t1").await,
        StatusCode::UNAUTHORIZED
    );
}
