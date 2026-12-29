//! Books on v1: list, detail with parts and chapters, play grant, progress.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::json;

const EPUB: &[u8] = b"PK-epub-bytes-0123456789";

pub struct Seed {
    pub lib: Id,
    pub ebook: Id,
    pub audio: Id,
    #[allow(dead_code)]
    pub part1: Id,
}

fn audio_file(dir: &DirRef, name: &str, part: u32) -> FileUpsert {
    FileUpsert {
        dir: dir.clone(),
        name: name.into(),
        size: 1000,
        mtime_ns: 5,
        created_ms: None,
        inode: None,
        kind: FileKind::Audio,
        part_no: Some(part),
        version_label: None,
        probe_tier: 1,
        media: Some(Tier1Info {
            container: "mp3".into(),
            duration_ms: Some(360_000),
            bitrate: Some(64_000),
            streams: Vec::new(),
            tags: None,
        }),
        existing_file: None,
    }
}

/// A books library with one e-book and a two-part audiobook (6 min each, three chapters).
pub fn seed(w: &World) -> Seed {
    let root = w.root.join("books");
    let abook = root.join("Big Book");
    std::fs::create_dir_all(&abook).unwrap();
    std::fs::write(root.join("Story.epub"), EPUB).unwrap();
    std::fs::write(abook.join("a.mp3"), vec![7u8; 1000]).unwrap();
    std::fs::write(abook.join("b.mp3"), vec![8u8; 1000]).unwrap();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Buecher".into(),
            kind: LibraryKind::Books,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let rdir = DirRef {
        library: lib.id,
        abs_path: root,
    };
    let adir = DirRef {
        library: lib.id,
        abs_path: abook,
    };
    DirRepo::upsert(&w.repos, &rdir, None, 0, 0, 0, 1).unwrap();
    DirRepo::upsert(&w.repos, &adir, None, 0, 0, 0, 1).unwrap();
    let mut ebook = item(
        lib.id,
        ItemKind::Book,
        "Story",
        "name:book:a:story",
        None::<ParentRef>,
        None,
        vec![FileUpsert {
            dir: rdir,
            name: "Story.epub".into(),
            size: EPUB.len() as u64,
            mtime_ns: 5,
            created_ms: None,
            inode: None,
            kind: FileKind::Book,
            part_no: None,
            version_label: None,
            probe_tier: 1,
            media: None,
            existing_file: None,
        }],
    );
    ebook.provider_ids.clear();
    let mut audio = item(
        lib.id,
        ItemKind::AudioBook,
        "Big Book",
        "name:book:b:big book",
        None::<ParentRef>,
        None,
        vec![audio_file(&adir, "a.mp3", 1), audio_file(&adir, "b.mp3", 2)],
    );
    audio.provider_ids.clear();
    let ids = ItemRepo::upsert_batch(&w.repos, vec![ebook, audio]).unwrap();
    let row = ItemRepo::by_id(&w.repos, ids[1]).unwrap().unwrap();
    let mut files = row.files.clone();
    files.sort_by_key(|f| f.part_no);
    FileRepo::set_chapters(
        &w.repos,
        files[0].id,
        &[(0, Some("One".into())), (30_000, Some("Two".into()))],
    )
    .unwrap();
    FileRepo::set_chapters(&w.repos, files[1].id, &[(0, Some("Three".into()))]).unwrap();
    ItemRepo::set_book_meta(
        &w.repos,
        ids[1],
        &BookMeta {
            author: Some("Ann Author".into()),
            narrator: Some("Nick Narrator".into()),
            series: Some("Saga".into()),
            series_no: Some(2.0),
            ..BookMeta::default()
        },
    )
    .unwrap();
    Seed {
        lib: lib.id,
        ebook: ids[0],
        audio: ids[1],
        part1: files[0].id,
    }
}

#[tokio::test]
async fn books_list_detail_play_and_progress() {
    let w = world();
    let s = seed(&w);
    let t = w.login("alice").await;

    let sys = w.send(get("/system")).await.json();
    assert!(
        sys["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "books"),
        "{sys}"
    );
    let libs = w.send(get("/libraries").token(&t)).await.json();
    assert!(libs.to_string().contains("\"books\""), "{libs}");

    let page = w.send(get("/books").token(&t)).await.json();
    assert_eq!(page["total"], 2, "{page}");
    let one = w.send(get("/books?kind=audiobook").token(&t)).await.json();
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    let c = &one["items"][0];
    assert_eq!(
        (
            c["kind"].as_str(),
            c["author"].as_str(),
            c["series"].as_str(),
            c["partCount"].as_i64(),
            c["durationMs"].as_i64()
        ),
        (
            Some("audiobook"),
            Some("Ann Author"),
            Some("Saga"),
            Some(2),
            Some(720_000)
        ),
        "{c}"
    );
    let bad = w.send(get("/books?kind=comic").token(&t)).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let d = w
        .send(get(&format!("/books/{}", s.audio)).token(&t))
        .await
        .json();
    assert_eq!(d["parts"].as_array().unwrap().len(), 2);
    assert_eq!(d["parts"][1]["offsetMs"], 360_000);
    assert_eq!(d["chapters"].as_array().unwrap().len(), 3);
    assert_eq!(d["chapters"][2]["startMs"], 360_000);
    assert_eq!(d["chapters"][2]["partNo"], 2);
    assert_eq!(d["canDownload"], true);
    let e = w
        .send(get(&format!("/books/{}", s.ebook)).token(&t))
        .await
        .json();
    assert_eq!(
        (
            e["book"]["kind"].as_str(),
            e["book"]["format"].as_str(),
            e["fileName"].as_str()
        ),
        (Some("ebook"), Some("epub"), Some("Story.epub")),
        "{e}"
    );
    assert!(e["parts"].as_array().unwrap().is_empty());

    // Play grants: one signed URL per part, Range works; the e-book comes as one file.
    let p = w
        .send(
            get(&format!("/books/{}/play", s.audio))
                .method(Method::POST)
                .token(&t)
                .json(json!({})),
        )
        .await
        .json();
    let parts = p["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2, "{p}");
    let r = w
        .send(
            get(parts[1]["url"]
                .as_str()
                .unwrap()
                .trim_start_matches("/swiftly/v1"))
            .header("range", "bytes=0-4"),
        )
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body.as_slice(), &[8u8; 5]);
    let pe = w
        .send(
            get(&format!("/books/{}/play", s.ebook))
                .method(Method::POST)
                .token(&t)
                .json(json!({})),
        )
        .await
        .json();
    assert_eq!(pe["parts"][0]["mime"], "application/epub+zip");
    let r = w
        .send(get(pe["parts"][0]["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("/swiftly/v1")))
        .await;
    assert_eq!(r.body.as_slice(), EPUB);

    // Progress over the whole book; 540 s of 720 s is 75 percent and not played.
    let pr = w
        .send(
            get(&format!("/books/{}/progress", s.audio))
                .method(Method::PUT)
                .token(&t)
                .json(json!({"positionMs": 540_000})),
        )
        .await;
    assert_eq!(pr.status, StatusCode::OK);
    let j = pr.json();
    assert_eq!(
        (
            j["positionMs"].as_i64(),
            j["played"].as_bool(),
            j["percent"].as_f64()
        ),
        (Some(540_000), Some(false), Some(75.0)),
        "{j}"
    );
    let rd = w
        .send(
            get(&format!("/books/{}/progress", s.ebook))
                .method(Method::PUT)
                .token(&t)
                .json(json!({"played": true})),
        )
        .await
        .json();
    assert_eq!(rd["played"], true);
    let bad = w
        .send(
            get(&format!("/books/{}/progress", s.audio))
                .method(Method::PUT)
                .token(&t)
                .json(json!({})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let list = w.send(get("/books?inProgress=true").token(&t)).await.json();
    assert_eq!(list["items"].as_array().unwrap().len(), 1, "{list}");

    // Not a book: 404.
    let r = w.send(get(&format!("/books/{}", s.lib)).token(&t)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// Without the download right an e-book's file is refused on every route that signs one; the
/// audiobook still plays.
#[tokio::test]
async fn an_ebook_needs_the_download_right_on_every_route() {
    let w = world();
    let s = seed(&w);
    let root = w.login("root").await;
    let r = w
        .send(
            get(&format!("/admin/users/{}", w.alice))
                .method(Method::PATCH)
                .token(&root)
                .json(json!({"enableContentDownloading": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let alice = w.login("alice").await;
    let d = w
        .send(get(&format!("/books/{}", s.ebook)).token(&alice))
        .await
        .json();
    assert_eq!(d["canDownload"], false, "{d}");
    let post = |path: &str, body: serde_json::Value| {
        get(path).method(Method::POST).token(&alice).json(body)
    };
    let play = w
        .send(post(&format!("/books/{}/play", s.ebook), json!({})))
        .await;
    assert_eq!(play.status, StatusCode::FORBIDDEN);
    let prep = w
        .send(post(
            "/playback/prepare",
            json!({"itemId": s.ebook.to_string()}),
        ))
        .await;
    assert_eq!(prep.status, StatusCode::FORBIDDEN);
    let plan = w
        .send(post(
            "/playback/plan",
            json!({"itemId": s.ebook.to_string(), "capabilities": {
                "containers": ["epub"], "videoCodecs": [], "audioCodecs": [], "subtitles": [],
                "maxHeight": 1080, "hdr": false, "dv": false
            }}),
        ))
        .await;
    assert_eq!(plan.status, StatusCode::FORBIDDEN);
    let audio = w
        .send(post(&format!("/books/{}/play", s.audio), json!({})))
        .await;
    assert_eq!(audio.status, StatusCode::OK);
}

/// The web sent `played: false` with every save and the place came back as 0, so resume never
/// showed; a place with `played: false` is kept, and `played: false` alone unmarks the book.
#[tokio::test]
async fn a_place_sent_with_played_false_is_kept() {
    let w = world();
    let s = seed(&w);
    let t = w.login("alice").await;
    let put = |body: serde_json::Value| {
        get(&format!("/books/{}/progress", s.audio))
            .method(Method::PUT)
            .token(&t)
            .json(body)
    };
    let j = w
        .send(put(json!({"positionMs": 120_000, "played": false})))
        .await
        .json();
    assert_eq!(
        (j["positionMs"].as_i64(), j["played"].as_bool()),
        (Some(120_000), Some(false)),
        "{j}"
    );
    let list = w.send(get("/books?inProgress=true").token(&t)).await.json();
    assert_eq!(list["items"].as_array().unwrap().len(), 1, "{list}");
    let done = w.send(put(json!({"played": true}))).await.json();
    assert_eq!(done["played"], true);
    let undone = w.send(put(json!({"played": false}))).await.json();
    assert_eq!(undone["played"], false, "{undone}");
}
