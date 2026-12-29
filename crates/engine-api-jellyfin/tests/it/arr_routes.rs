//! What Radarr and Sonarr call on a Jellyfin server: connection test, `Library/Media/Updated`,
//! `Library/Refresh`, `Notifications/Admin`, and the API key they authenticate with.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{get, world};
use serde_json::json;

#[derive(Default)]
struct Rec(Mutex<Vec<String>>);

impl engine_api_jellyfin::Hooks for Rec {
    fn scan_all(&self) {
        self.0.lock().unwrap().push("all".into());
    }
    fn scan_title(&self, provider: engine_domain::Provider, id: &str) {
        self.0
            .lock()
            .unwrap()
            .push(format!("title {provider:?} {id}"));
    }
    fn scan_paths(&self, p: Vec<PathBuf>) {
        self.0.lock().unwrap().push(format!(
            "paths {}",
            p.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("|")
        ));
    }
}

fn make_admin(w: &common::World) {
    use engine_domain::UserRepo;
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
}

/// A world whose router records scans, and an API key made the way an admin makes it.
async fn setup() -> (common::World, Arc<Rec>, String) {
    let rec = Arc::new(Rec::default());
    let mut w = world();
    make_admin(&w);
    w.app = engine_api_jellyfin::router_with_hooks(
        w.core.clone(),
        std::time::Duration::from_secs(30),
        engine_api_jellyfin::SocketConfig::default(),
        Arc::clone(&rec) as Arc<dyn engine_api_jellyfin::Hooks>,
    );
    let admin = w.login("alice").await;
    let made = w
        .send(
            get("/Auth/Keys?app=Radarr")
                .method(Method::POST)
                .token(&admin),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK);
    let key = made.json()["AccessToken"].as_str().unwrap().to_owned();
    (w, rec, key)
}

fn updated(path: &str) -> serde_json::Value {
    json!({"Updates": [{"Path": path, "UpdateType": "Created"}]})
}

async fn post_updated(w: &common::World, key: &str, body: serde_json::Value) -> StatusCode {
    w.send(
        get("/Library/Media/Updated")
            .method(Method::POST)
            .header("x-mediabrowser-token", key)
            .json(body),
    )
    .await
    .status
}

#[tokio::test]
async fn media_updated_inside_a_root_is_a_targeted_scan() {
    let (w, rec, key) = setup().await;
    let inside = w.root.join("movies").join("New Movie (2024)");
    let s = post_updated(&w, &key, updated(&inside.display().to_string())).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let log = rec.0.lock().unwrap().clone();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(
        log[0].starts_with("paths ") && log[0].ends_with("New Movie (2024)"),
        "{log:?}"
    );
    assert!(!log.contains(&"all".to_owned()), "no full scan");
}

#[tokio::test]
async fn media_updated_outside_a_root_or_with_dotdot_is_ignored() {
    let (w, rec, key) = setup().await;
    let movies = w.root.join("movies");
    let sneaky = format!("{}/../../etc", movies.display());
    for p in ["/etc/passwd", "relative/dir", sneaky.as_str(), "/"] {
        assert_eq!(
            post_updated(&w, &key, updated(p)).await,
            StatusCode::NO_CONTENT,
            "{p}"
        );
    }
    assert!(
        rec.0.lock().unwrap().is_empty(),
        "{:?}",
        rec.0.lock().unwrap()
    );
    let bad = w
        .send(
            get("/Library/Media/Updated")
                .method(Method::POST)
                .header("x-mediabrowser-token", &key)
                .json(json!({"x": 1})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn media_updated_needs_an_admin_key() {
    let (w, rec, key) = setup().await;
    let inside = w.root.join("movies").join("x").display().to_string();
    let r = w
        .send(
            get("/Library/Media/Updated")
                .method(Method::POST)
                .json(updated(&inside)),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // the key in the query never authorizes a write
    let r = w
        .send(
            get(&format!("/Library/Media/Updated?api_key={key}"))
                .method(Method::POST)
                .json(updated(&inside)),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let bob = w.login("bob").await;
    let r = w
        .send(
            get("/Library/Media/Updated")
                .method(Method::POST)
                .token(&bob)
                .json(updated(&inside)),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refresh_notification_and_connection_test_with_the_key() {
    let (w, rec, key) = setup().await;
    let with_key = |p: &str, m: Method| get(p).method(m).header("x-mediabrowser-token", &key);
    let r = w.send(with_key("/System/Configuration", Method::GET)).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(with_key("/Library/Refresh", Method::POST)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.0.lock().unwrap().clone(), vec!["all".to_owned()]);
    let n = json!({"Name": "Movie added", "Description": "New Movie (2024)", "ImageUrl": "x"});
    let r = w
        .send(with_key("/Notifications/Admin", Method::POST).json(n.clone()))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(with_key("/Notifications/Admin", Method::POST).json(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    for (m, p) in [
        (Method::POST, "/Library/Refresh"),
        (Method::POST, "/Notifications/Admin"),
    ] {
        let r = w.send(get(p).method(m.clone())).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {p} without a key");
        let bob = w.login("bob").await;
        let r = w
            .send(get(p).method(m.clone()).token(&bob).json(n.clone()))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} for a user");
    }
    // Reading the configuration needs a sign-in, no more (Jellyfin's `[Authorize]`), and what a
    // person reads is these fixed values, nothing of the server.
    let r = w.send(get("/System/Configuration")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let bob = w.login("bob").await;
    let r = w.send(get("/System/Configuration").token(&bob)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({
            "PreferredMetadataLanguage": "en",
            "MetadataCountryCode": "US",
            "EnableMetrics": false,
            "IsStartupWizardCompleted": true,
            "EnableFolderView": false,
        })
    );
}

#[tokio::test]
async fn auth_keys_create_list_delete() {
    let (w, _rec, key) = setup().await;
    let admin = w.login("alice").await;
    let list = w.send(get("/Auth/Keys").token(&admin)).await.json();
    assert_eq!(list["Items"][0]["AppName"], "Radarr");
    let r = w
        .send(
            get(&format!("/Auth/Keys/{key}"))
                .method(Method::DELETE)
                .token(&admin),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(get("/System/Configuration").header("x-mediabrowser-token", &key))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

// ---- `Path`: the real file path, for administrators and API keys only ----

fn paths_in(v: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut walk = |it: &serde_json::Value| {
        if let Some(p) = it["Path"].as_str() {
            out.push(p.to_owned());
        }
        for s in it["MediaSources"].as_array().into_iter().flatten() {
            if let Some(p) = s["Path"].as_str() {
                out.push(p.to_owned());
            }
        }
    };
    match v["Items"].as_array() {
        Some(items) => items.iter().for_each(&mut walk),
        None => walk(v),
    }
    out
}

#[tokio::test]
async fn path_is_real_for_admin_and_key_and_absent_for_a_user() {
    let (w, _rec, key) = setup().await;
    let admin = w.login("alice").await;
    let bob = w.login("bob").await;
    let movie = w
        .root
        .join("movies")
        .join("Movie (2020).mkv")
        .display()
        .to_string();
    let ep1 = w
        .root
        .join("shows")
        .join("S01E01.mkv")
        .display()
        .to_string();
    let list = "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path";
    let detail = format!("/Items/{}", w.movie);
    let user_list = format!(
        "/Users/{}/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path",
        w.alice
    );
    let eps = format!("/Shows/{}/Episodes?Fields=Path", w.series);
    for (who, req) in [
        ("admin", get(list).token(&admin)),
        ("key", get(list).header("x-mediabrowser-token", &key)),
    ] {
        let v = w.send(req).await.json();
        assert!(paths_in(&v).contains(&movie), "{who} list: {v}");
    }
    let v = w.send(get(&user_list).token(&admin)).await.json();
    assert!(paths_in(&v).contains(&movie), "Users/{{id}}/Items: {v}");
    for (who, req) in [
        ("admin", get(&detail).token(&admin)),
        ("key", get(&detail).header("x-mediabrowser-token", &key)),
    ] {
        let v = w.send(req).await.json();
        let p = paths_in(&v);
        assert_eq!(
            p,
            vec![movie.clone(), movie.clone()],
            "{who} detail: Path and MediaSources[0].Path"
        );
    }
    let v = w.send(get(&eps).token(&admin)).await.json();
    assert!(paths_in(&v).contains(&ep1), "episodes: {v}");
    // without the field a list carries no path (like Jellyfin), a detail does
    let v = w
        .send(get("/Items?Recursive=true&IncludeItemTypes=Movie").token(&admin))
        .await
        .json();
    assert!(paths_in(&v).is_empty(), "{v}");

    // a normal user never learns a server path, whatever the route
    let user_list = format!(
        "/Users/{}/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path,MediaSources",
        w.bob
    );
    let list_ms = "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path,MediaSources";
    for uri in [list, list_ms, &detail, &user_list] {
        let r = w.send(get(uri).token(&bob)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        let body = r.json();
        assert!(paths_in(&body).is_empty(), "{uri}: {body}");
        assert!(
            !body.to_string().contains(&w.root.display().to_string()),
            "{uri} leaks the root: {body}"
        );
    }
    let pb = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .method(Method::POST)
                .token(&bob)
                .json(json!({})),
        )
        .await;
    assert_eq!(pb.status, StatusCode::OK);
    assert!(
        !pb.json()
            .to_string()
            .contains(&w.root.display().to_string())
    );
    let pa = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .method(Method::POST)
                .token(&admin)
                .json(json!({})),
        )
        .await;
    assert!(
        paths_in(&pa.json()["MediaSources"][0]).contains(&movie),
        "{}",
        pa.json()
    );
}

#[derive(Default)]
struct Outside(Mutex<Vec<String>>);

impl engine_api_jellyfin::Hooks for Outside {
    fn path_outside_libraries(&self, p: &std::path::Path) {
        self.0.lock().unwrap().push(format!("out {}", p.display()));
    }
    fn path_inside_libraries(&self) {
        self.0.lock().unwrap().push("in".into());
    }
}

#[tokio::test]
async fn media_updated_under_another_mount_is_reported_not_scanned() {
    let out = Arc::new(Outside::default());
    let mut w = world();
    make_admin(&w);
    w.app = engine_api_jellyfin::router_with_hooks(
        w.core.clone(),
        std::time::Duration::from_secs(30),
        engine_api_jellyfin::SocketConfig::default(),
        Arc::clone(&out) as Arc<dyn engine_api_jellyfin::Hooks>,
    );
    let admin = w.login("alice").await;
    let post = |body| {
        get("/Library/Media/Updated")
            .method(Method::POST)
            .token(&admin)
            .json(body)
    };
    let r = w.send(post(updated("/movies/Some Movie (2024)"))).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w.send(post(updated("relative/x"))).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        out.0.lock().unwrap().clone(),
        vec!["out /movies/Some Movie (2024)".to_owned()]
    );
    let inside = w.root.join("movies").join("x").display().to_string();
    w.send(post(updated(&inside))).await;
    assert_eq!(out.0.lock().unwrap().last().unwrap(), "in");
}

// ---- ARR-1: Movies/Updated, Series/Updated, MediaFolders, VirtualFolders, Jellyseerr's key ----

#[tokio::test]
async fn movies_and_series_updated_scan_the_title_by_its_provider_id() {
    let (w, rec, key) = setup().await;
    let post = |p: &str| {
        get(p)
            .method(Method::POST)
            .header("x-mediabrowser-token", &key)
    };
    // Radarr/Sonarr on Emby style: ids in the query, no body. Case of the key does not matter.
    for p in [
        "/Library/Movies/Updated?tmdbId=603",
        "/Library/Movies/Added?tmdbid=603",
        "/Library/Movies/Updated?imdbId=tt0133093",
        "/Library/Series/Updated?tvdbId=81189",
        "/Library/Series/Added?TvdbId=81189",
    ] {
        let r = w.send(post(p)).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{p}");
    }
    assert_eq!(
        rec.0.lock().unwrap().clone(),
        [
            "title Tmdb 603",
            "title Tmdb 603",
            "title Imdb tt0133093",
            "title Tvdb 81189",
            "title Tvdb 81189"
        ]
    );
    // No id: nothing is scanned (Jellyfin does nothing either), and never a full scan.
    let r = w.send(post("/Library/Series/Updated")).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.0.lock().unwrap().len(), 5);
    // An `Updates` body is read like Library/Media/Updated.
    let inside = w.root.join("movies").join("Body Movie (2024)");
    let r = w
        .send(post("/Library/Movies/Updated").json(updated(&inside.display().to_string())))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(
        rec.0
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .ends_with("Body Movie (2024)")
    );
    // Admin only, signed in only.
    for p in [
        "/Library/Movies/Updated?tmdbId=1",
        "/Library/Series/Updated?tvdbId=1",
    ] {
        assert_eq!(
            w.send(get(p).method(Method::POST)).await.status,
            StatusCode::UNAUTHORIZED
        );
        let bob = w.login("bob").await;
        let r = w.send(get(p).method(Method::POST).token(&bob)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{p}");
    }
}

/// Jellyseerr's Jellyfin setup: it creates a key (`POST Auth/Keys?app=Jellyseerr`), then reads
/// `Library/MediaFolders`, `Library/VirtualFolders`, `Users` and `System/Info` with it, as header
/// `X-Emby-Token` or query `api_key`.
#[tokio::test]
async fn jellyseerr_creates_a_key_and_reads_the_libraries_with_it() {
    let (w, _rec, _radarr_key) = setup().await;
    let admin = w.login("alice").await;
    let made = w
        .send(
            get("/Auth/Keys?app=Jellyseerr")
                .method(Method::POST)
                .token(&admin),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK);
    let key = made.json()["AccessToken"].as_str().unwrap().to_owned();
    assert!(!key.is_empty());
    let list = w.send(get("/Auth/Keys").token(&admin)).await.json();
    assert!(
        list["Items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["AppName"] == "Jellyseerr"),
        "{list}"
    );
    let folders = w
        .send(get("/Library/MediaFolders").header("x-emby-token", &key))
        .await;
    assert_eq!(folders.status, StatusCode::OK);
    let f = folders.json();
    let items = f["Items"].as_array().unwrap();
    assert!(!items.is_empty());
    let types: Vec<&str> = items
        .iter()
        .filter_map(|i| i["CollectionType"].as_str())
        .collect();
    assert!(
        types.contains(&"movies") && types.contains(&"tvshows"),
        "{types:?}"
    );
    for i in items {
        assert!(i["Id"].as_str().is_some_and(|s| s.len() == 32), "{i}");
        assert!(i["Name"].as_str().is_some());
    }
    // Jellyseerr sends the key inside X-Emby-Authorization; `api_key` in the query is for media
    // streams only (SECURITY.md 2.2) and is refused on this route.
    let q = w
        .send(get(&format!("/Library/VirtualFolders?api_key={key}")))
        .await;
    assert_eq!(q.status, StatusCode::UNAUTHORIZED);
    let virt = w
        .send(get("/Library/VirtualFolders").header(
            "x-emby-authorization",
            &format!(
                r#"MediaBrowser Client="Jellyseerr", Device="Jellyseerr", DeviceId="seerr-1", Version="2.0", Token="{key}""#
            ),
        ))
        .await;
    assert_eq!(virt.status, StatusCode::OK);
    let v = virt.json();
    let first = &v[0];
    assert!(first["Name"].is_string() && first["ItemId"].is_string());
    assert!(
        first["Locations"].as_array().is_some_and(|l| !l.is_empty()),
        "{first}"
    );
    assert!(first["CollectionType"].is_string());
    let users = w.send(get("/Users").header("x-emby-token", &key)).await;
    assert_eq!(users.status, StatusCode::OK);
    // A normal user may not create a key, and may list media folders but not virtual folders.
    let bob = w.login("bob").await;
    let r = w
        .send(get("/Auth/Keys?app=x").method(Method::POST).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get("/Library/VirtualFolders").token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

/// SEC-15: a PIN sign-in of an administrator is no administrator, so it gets no file paths.
#[tokio::test]
async fn path_is_absent_for_a_pin_session_of_an_admin() {
    let (w, _rec, _key) = setup().await;
    let admin = w.login("alice").await;
    let r = w
        .send(
            get(&format!("/Users/{}/EasyPassword", w.alice))
                .method(Method::POST)
                .token(&admin)
                .json(serde_json::json!({"NewPw": "4711", "CurrentPw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let login = common::Req {
        headers: vec![(
            "authorization",
            r#"MediaBrowser Client="Other", Device="Tablet", DeviceId="dev-2", Version="1""#.into(),
        )],
        ..get("/Users/AuthenticateByName")
    }
    .method(Method::POST)
    .json(serde_json::json!({"Username": "alice", "Pw": "4711"}))
    .peer("192.168.1.5");
    let res = w.send(login).await;
    assert_eq!(res.status, StatusCode::OK);
    let pin = res.json()["AccessToken"].as_str().unwrap().to_owned();
    for uri in [
        "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=Path,MediaSources".to_owned(),
        format!("/Items/{}", w.movie),
    ] {
        let v = w.send(get(&uri).token(&pin)).await.json();
        assert!(paths_in(&v).is_empty(), "{uri}: {v}");
    }
}

/// Jellyfin's `PreferredMetadataLanguage` and `MetadataCountryCode` are what the wizard stored.
#[tokio::test]
async fn the_configuration_names_the_chosen_metadata_language() {
    let w = world();
    let t = w.login("bob").await;
    for (language, country, want) in [
        ("de-DE", "AT", ["de", "AT"]),
        ("de-CH", "", ["de", "CH"]),
        ("fr", "", ["fr", "FR"]),
        ("en", "", ["en", "US"]),
        ("", "", ["en", "US"]),
    ] {
        for (key, value) in [
            ("metadata.language", language),
            ("metadata.country", country),
        ] {
            engine_domain::SettingRepo::set(&w.repos, key, json!(value), 1).unwrap();
        }
        let v = w.send(get("/System/Configuration").token(&t)).await.json();
        let got = [&v["PreferredMetadataLanguage"], &v["MetadataCountryCode"]];
        assert_eq!(got, want, "{language} {country}");
    }
}
