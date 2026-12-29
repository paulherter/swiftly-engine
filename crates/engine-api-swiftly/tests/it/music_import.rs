//! Drop import for music: multipart zip or loose files into a staging folder of a music library.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::sync::Arc;

use axum::Extension;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_api_swiftly::MusicImportSettings;
use engine_domain::{LibraryKind, LibraryRepo, NewLibrary, SettingRepo};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

use crate::common::*;

const B: &str = "XBOUNDARYX";

fn multipart(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in parts {
        out.extend_from_slice(
            format!("--{B}\r\nContent-Disposition: form-data; name=\"f\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
        );
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{B}--\r\n").as_bytes());
    out
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut z = zip::ZipWriter::new(&mut buf);
    let o = zip::write::SimpleFileOptions::default();
    for (n, d) in entries {
        z.start_file(*n, o).unwrap();
        z.write_all(d).unwrap();
    }
    z.finish().unwrap();
    buf.into_inner()
}

struct Rig {
    w: World,
    lib: engine_domain::Id,
    root: std::path::PathBuf,
    token: String,
}

async fn rig() -> Rig {
    let mut w = world();
    let root = w.root.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    w.app = w.app.clone().layer(Extension(MusicImportSettings(
        Arc::new(w.repos.clone()) as Arc<dyn SettingRepo>
    )));
    let token = w.login("root").await;
    Rig {
        w,
        lib: lib.id,
        root,
        token,
    }
}

async fn post(r: &Rig, uri: &str, token: &str, body: Vec<u8>) -> Resp {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", format!("multipart/form-data; boundary={B}"))
        .body(Body::from(body))
        .unwrap();
    let res = r.w.app.clone().oneshot(req).await.unwrap();
    let (p, b) = res.into_parts();
    Resp {
        status: p.status,
        headers: p.headers,
        body: b.collect().await.unwrap().to_bytes().to_vec(),
    }
}

fn files_under(root: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn zip_and_loose_files_land_in_a_staging_folder_and_the_rest_is_refused() {
    let r = rig().await;
    let z = zip_of(&[
        ("Artist/Album/01 One.flac", b"aaaa"),
        ("Artist/Album/cover.jpg", b"img"),
        ("../evil.mp3", b"x"),
        ("/abs.mp3", b"x"),
        ("/abs/x.mp3", b"x"),
        ("C:/win/x.mp3", b"x"),
        ("C:x.mp3", b"x"),
        ("\\share\\x.mp3", b"x"),
        ("Artist/Album/02 Two.mp3", b"bbbbbb"),
    ]);
    let body = multipart(&[
        ("album.zip", z),
        ("loose.ogg", b"oooo".to_vec()),
        ("notes.txt", b"t".to_vec()),
    ]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &r.token,
        body,
    )
    .await;
    assert_eq!(
        res.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&res.body)
    );
    let j = res.json();
    assert_eq!(j["scanStarted"], true);
    let folder = j["folder"].as_str().unwrap();
    assert!(folder.starts_with("Swiftly Import/"));
    let landed: Vec<String> = files_under(&r.root);
    assert_eq!(landed.len(), 3, "{landed:?}");
    assert!(landed.iter().all(|f| f.starts_with(folder)));
    assert!(
        landed
            .iter()
            .any(|f| f.ends_with("Artist/Album/01 One.flac"))
    );
    assert!(landed.iter().any(|f| f.ends_with("loose.ogg")));
    let reasons: Vec<(String, String)> = j["refused"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["name"].as_str().unwrap().into(),
                x["reason"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert!(reasons.contains(&("Artist/Album/cover.jpg".into(), "not_audio".into())));
    assert!(reasons.contains(&("../evil.mp3".into(), "unsafe_path".into())));
    assert!(reasons.contains(&("/abs.mp3".into(), "unsafe_path".into())));
    for abs in ["/abs/x.mp3", "C:/win/x.mp3", "C:x.mp3", "\\share\\x.mp3"] {
        assert!(
            reasons.contains(&(abs.into(), "unsafe_path".into())),
            "{abs}: {reasons:?}"
        );
    }
    assert!(
        !files_under(&r.root)
            .iter()
            .any(|f| f.contains("abs/x.mp3") || f.contains("win/"))
    );
    assert!(reasons.contains(&("notes.txt".into(), "not_audio".into())));
    // Nothing escaped the library folder, and no temporary upload is left.
    assert!(!r.w.root.join("evil.mp3").exists() && !r.root.join("evil.mp3").exists());
    assert!(!files_under(&r.root).iter().any(|f| f.contains("part-")));
}

#[tokio::test]
async fn a_loose_name_with_traversal_and_a_non_music_library_are_refused() {
    let r = rig().await;
    let body = multipart(&[("../../x.mp3", b"x".to_vec())]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &r.token,
        body,
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.json()["scanStarted"], false);
    assert_eq!(res.json()["refused"][0]["reason"], "unsafe_path");
    assert!(files_under(&r.root).is_empty());
    // Not a music library.
    let body = multipart(&[("a.mp3", b"x".to_vec())]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.w.lib_movies),
        &r.token,
        body,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_music_library_switched_off_and_a_film_library_with_the_flag_are_refused() {
    let r = rig().await;
    for (name, kind, music_enabled) in [
        ("Off", LibraryKind::Music, false),
        ("Films", LibraryKind::Movies, true),
    ] {
        let root = r.w.root.join(name);
        std::fs::create_dir_all(&root).unwrap();
        let lib = LibraryRepo::create(
            &r.w.repos,
            NewLibrary {
                name: name.into(),
                kind,
                roots: vec![root.clone()],
                language: None,
                country: None,
                music_enabled,
                now: 1,
            },
        )
        .unwrap();
        let body = multipart(&[("a.mp3", b"x".to_vec())]);
        let res = post(
            &r,
            &format!("/admin/music/import?library={}", lib.id),
            &r.token,
            body,
        )
        .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{name}");
        assert!(files_under(&root).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn only_admins_import_and_the_size_cap_is_a_setting() {
    let r = rig().await;
    let bob = r.w.login("bob").await;
    let body = multipart(&[("a.mp3", b"x".to_vec())]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &bob,
        body.clone(),
    )
    .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);

    let res = r.w.send(get("/admin/music/import").token(&r.token)).await;
    assert_eq!(res.json()["maxMb"], 2048);
    let res =
        r.w.send(
            get("/admin/music/import")
                .method(Method::PUT)
                .token(&r.token)
                .json(json!({"maxMb": 1})),
        )
        .await;
    assert_eq!(res.json()["maxMb"], 1);
    // 2 MB of audio against a 1 MB cap.
    let big = multipart(&[("big.flac", vec![7u8; 2 * 1024 * 1024])]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &r.token,
        big,
    )
    .await;
    assert_eq!(
        res.status,
        StatusCode::FORBIDDEN,
        "{}",
        String::from_utf8_lossy(&res.body)
    );
    assert!(
        files_under(&r.root).is_empty(),
        "a refused upload leaves nothing behind"
    );
    // A zip that inflates past the cap lands nothing of the oversized entry.
    let z = zip_of(&[("bomb.flac", &vec![0u8; 3 * 1024 * 1024])]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &r.token,
        multipart(&[("b.zip", z)]),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.json()["refused"][0]["reason"], "too_large");
    assert!(files_under(&r.root).is_empty());
}

#[tokio::test]
async fn a_music_folder_the_server_may_not_write_is_a_clear_409_not_a_500() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig().await;
    std::fs::set_permissions(&r.root, std::fs::Permissions::from_mode(0o555)).unwrap();
    // A process with the right to write anyway (root) cannot show this case.
    if std::fs::create_dir(r.root.join("probe")).is_ok() {
        return;
    }
    let body = multipart(&[("a.flac", b"x".to_vec())]);
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &r.token,
        body,
    )
    .await;
    std::fs::set_permissions(&r.root, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.json());
    assert_eq!(res.json()["code"], "music_folder_read_only");
    assert_eq!(
        res.json()["message"],
        "Der Musikordner ist schreibgeschützt."
    );
    assert!(files_under(&r.root).is_empty());
}

/// The disk of the library is not there.
struct Away;
impl engine_api_swiftly::ScanTrigger for Away {
    fn trigger(&self, _: engine_domain::Id) {}
    fn ready(&self, _: &std::path::Path) -> bool {
        false
    }
}

#[tokio::test]
async fn an_upload_is_refused_while_the_disk_of_the_library_is_away() {
    let mut r = rig().await;
    r.w.app = engine_api_swiftly::router(engine_api_swiftly::V1State {
        core: r.w.core.clone(),
        health: engine_api_swiftly::HealthBoard::default(),
        scan: Arc::new(Away),
        info: Arc::new(engine_api_swiftly::ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: None,
        setup_token_file: None,
    })
    .layer(Extension(engine_api_swiftly::MusicOn))
    .layer(Extension(MusicImportSettings(
        Arc::new(r.w.repos.clone()) as Arc<dyn SettingRepo>
    )));
    let res = post(
        &r,
        &format!("/admin/music/import?library={}", r.lib),
        &r.token,
        multipart(&[("a.mp3", b"x".to_vec())]),
    )
    .await;
    assert_eq!(res.status, StatusCode::SERVICE_UNAVAILABLE);
    let text = String::from_utf8_lossy(&res.body).into_owned();
    assert!(
        text.contains("Der Medienordner ist nicht erreichbar"),
        "{text}"
    );
    assert!(!r.root.join("Swiftly Import").exists());
}
