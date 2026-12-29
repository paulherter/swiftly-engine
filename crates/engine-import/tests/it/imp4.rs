#![allow(clippy::unwrap_used, clippy::expect_used)]
//! IMP-4: auto-detect on a temp folder layout, path-map suggestion from real source paths, the
//! unified request on a Jellyfin database copy, and avatars by URL (guard + re-encode).
use crate::common;

use std::io::Cursor;

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use common::fake_server::{Data, Fake, Mode as FakeMode, start};
use common::plex_fixture::plex;
use common::*;
use engine_import::{
    DetectOptions, Mode, Request, Source, UrlAvatars, detect, run_request, suggest_request,
};

fn jf_request(path: &std::path::Path, dry: bool) -> Request {
    Request {
        source: Source::Jellyfin,
        mode: Mode::File,
        location: path.display().to_string(),
        token: None,
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
        images_dir: None,
        favourites_from_ratings: false,
    }
}

#[test]
fn unified_request_runs_a_jellyfin_database_copy() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let dry = run_request(&w.store, &jf_request(&jf.path, true), None).unwrap();
    assert!(dry.users.in_jellyfin > 0);
    let first = run_request(&w.store, &jf_request(&jf.path, false), None).unwrap();
    assert_eq!(first.users.created, dry.users.created);
    assert_eq!(
        run_request(&w.store, &jf_request(&jf.path, false), None)
            .unwrap()
            .users
            .created,
        0
    );
}

#[test]
fn detect_finds_mounted_folders_and_a_server_on_the_same_host() {
    let dir = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let jf = jellyfin(src.path());
    let px = plex(src.path());
    let root = dir.path().join("import");
    let put = |rel: &str, from: Option<&std::path::Path>| {
        let to = root.join(rel);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        match from {
            Some(f) => std::fs::copy(f, &to).map(|_| ()).unwrap(),
            None => std::fs::write(&to, b"x").unwrap(),
        }
    };
    put("jellyfin/data/jellyfin.db", Some(&jf.path));
    std::fs::write(
        root.join("jellyfin/data/device.txt"),
        "0A1B2C3D-4e5f-6071-8293-a4b5c6d7e8f9\n",
    )
    .unwrap();
    put(
        "plex/Plug-in Support/Databases/com.plexapp.plugins.library.db",
        Some(&px.path),
    );
    put("emby/data/library.db", None);
    // A running Jellyfin on "this host" (the fake listens on 127.0.0.1).
    let server = start(Fake {
        data: Data::default(),
        mode: FakeMode::Normal,
        product: "Jellyfin Server",
        token: "k",
        cap: 10,
        hits: Default::default(),
    });
    let port: u16 = server.url.rsplit(':').next().unwrap().parse().unwrap();
    let found = detect(&DetectOptions {
        folders: vec![root],
        hosts: vec!["127.0.0.1".into()],
        ports: vec![port, 1],
        ..Default::default()
    });
    let has = |s: &str, m: &str| found.iter().any(|d| d.source == s && d.mode == m);
    assert!(has("jellyfin", "file"), "{found:?}");
    assert!(has("plex", "file"), "{found:?}");
    assert!(has("emby", "file"), "{found:?}");
    assert!(has("jellyfin", "api"), "{found:?}");
    assert_eq!(found.len(), 4, "{found:?}");
    let jfile = found
        .iter()
        .find(|d| d.source == "jellyfin" && d.mode == "file")
        .unwrap();
    assert!(jfile.users.unwrap() > 0 && jfile.titles.unwrap() > 0);
    // The server id Jellyfin keeps in data/device.txt (WP4), as plain 32 hex digits.
    assert_eq!(
        jfile.server_id.as_deref(),
        Some("0a1b2c3d4e5f60718293a4b5c6d7e8f9")
    );
    let plex_file = found.iter().find(|d| d.source == "plex").unwrap();
    assert_eq!(plex_file.users, Some(3));
    let api = found.iter().find(|d| d.mode == "api").unwrap();
    assert_eq!(api.location, server.url);
    // Nothing mounted, nothing running: nothing found.
    let none = detect(&DetectOptions {
        folders: vec![dir.path().join("empty")],
        hosts: vec!["127.0.0.1".into()],
        ports: vec![1],
        ..Default::default()
    });
    assert!(none.is_empty());
}

#[test]
fn path_map_is_suggested_from_the_tails_of_sample_paths() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // The fixture's files live under /media in Jellyfin and under /data/Filme in the engine.
    let s = suggest_request(&w.store, &jf_request(&jf.path, true)).unwrap();
    assert!(!s.is_empty());
    assert!(
        s.iter()
            .all(|x| x.from.starts_with("/media") && x.to.starts_with("/data")),
        "{s:?}"
    );
    assert!(s[0].votes >= 1 && s[0].sampled <= 20);
}

// ---- avatars by URL ----

fn png_with_junk() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(900, 700, image::Rgb([200, 30, 30]));
    let mut b = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut b, image::ImageFormat::Png)
        .unwrap();
    let mut v = b.into_inner();
    v.extend_from_slice(b"SECRET-METADATA-TRAILER");
    v
}

fn image_server() -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(l.local_addr().unwrap().port()).unwrap();
                let app = Router::new()
                    .route(
                        "/ok.png",
                        get(|| async { ([(header::CONTENT_TYPE, "image/png")], png_with_junk()) }),
                    )
                    .route(
                        "/text",
                        get(|| async {
                            ([(header::CONTENT_TYPE, "text/html")], "<html>").into_response()
                        }),
                    )
                    .route(
                        "/big",
                        get(|| async {
                            (
                                [(header::CONTENT_TYPE, "image/png")],
                                vec![0u8; 3 * 1024 * 1024],
                            )
                        }),
                    )
                    .route(
                        "/fake.png",
                        get(|| async {
                            (
                                [(header::CONTENT_TYPE, "image/png")],
                                b"not an image at all".to_vec(),
                            )
                        }),
                    );
                axum::serve(l, app).await.unwrap();
            });
    });
    format!("http://127.0.0.1:{}", rx.recv().unwrap())
}

#[test]
fn avatar_from_the_import_server_is_decoded_and_re_encoded() {
    let base = image_server();
    let guard = UrlAvatars::new(Some(&base), Some("tok"));
    let out = guard.fetch(&format!("{base}/ok.png")).unwrap();
    assert!(
        out.starts_with(&[0xff, 0xd8, 0xff]),
        "a picture without alpha becomes a JPEG"
    );
    assert!(
        !out.windows(6).any(|w| w == b"SECRET"),
        "trailing data is gone"
    );
    let img = image::load_from_memory(&out).unwrap();
    assert!(
        img.width().max(img.height()) <= 512,
        "{}x{}",
        img.width(),
        img.height()
    );
    // Wrong kind of answer, too big, or only pretending to be a picture.
    for p in ["/text", "/big", "/fake.png"] {
        assert!(guard.fetch(&format!("{base}{p}")).is_err(), "{p}");
    }
}

#[test]
fn avatar_addresses_that_are_private_loopback_or_foreign_are_refused() {
    let base = image_server();
    let port = base.rsplit(':').next().unwrap();
    let guard = UrlAvatars::new(Some(&base), None);
    for bad in [
        "http://127.0.0.1:1/ok.png".to_string(),
        format!("http://localhost:{port}/ok.png"),
        "http://169.254.169.254/latest/meta-data".into(),
        "http://10.0.0.5/a.png".into(),
        "http://192.168.1.10:32400/a.png".into(),
        "http://[::1]/a.png".into(),
        "http://plex.tv.evil.example/a.png".into(),
        "http://127.0.0.1.evil.example/a.png".into(),
        format!("http://user:pw@127.0.0.1:{port}/ok.png"),
        "file:///etc/passwd".into(),
        "ftp://plex.tv/a.png".into(),
    ] {
        assert!(guard.fetch(&bad).is_err(), "{bad} must be refused");
    }
    // With no import server at all, even the base's own address is foreign.
    assert!(
        UrlAvatars::new(None, None)
            .fetch(&format!("{base}/ok.png"))
            .is_err()
    );
}

#[test]
fn the_engine_itself_is_not_listed_as_a_source() {
    let server = start(Fake {
        data: Data::default(),
        mode: FakeMode::Normal,
        product: "Jellyfin Server",
        token: "k",
        cap: 10,
        hits: Default::default(),
    });
    let port: u16 = server.url.rsplit(':').next().unwrap().parse().unwrap();
    let empty = tempfile::tempdir().unwrap();
    let run = |own: engine_import::OwnServer| {
        detect(&DetectOptions {
            folders: vec![empty.path().to_path_buf()],
            hosts: vec!["127.0.0.1".into()],
            ports: vec![port],
            own,
        })
    };
    // Control: not the engine, so it is listed.
    assert_eq!(run(engine_import::OwnServer::default()).len(), 1);
    // Same server id (dashes and case do not matter): skipped.
    let by_id = run(engine_import::OwnServer {
        id: Some("fakeid0001".into()),
        port: None,
    });
    assert!(by_id.is_empty(), "{by_id:?}");
    // Own port on a loopback address: skipped without asking.
    let by_port = run(engine_import::OwnServer {
        id: None,
        port: Some(port),
    });
    assert!(by_port.is_empty(), "{by_port:?}");
    // A different id and port stay listed.
    let other = run(engine_import::OwnServer {
        id: Some("someone-else".into()),
        port: Some(1),
    });
    assert_eq!(other.len(), 1);
}
