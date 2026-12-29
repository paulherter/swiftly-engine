//! Books and audiobooks over the Jellyfin routes: a Plappa / JellyBook style request set
//! (views, item lists by type, Latest, search, item detail with chapters, stream, download,
//! progress) and the Folder-leak checks of review follow-up 7.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use axum::http::{Method, StatusCode};
use engine_core::Core;
use engine_domain::*;
use serde_json::{Value, json};

const EPUB: &[u8] = b"PK-epub-bytes-0123456789";

pub struct Seed {
    pub lib: Id,
    pub ebook: Id,
    pub audio: Id,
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

async fn ok(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}");
    r.json()
}

fn types_of(v: &Value) -> Vec<(String, String)> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["Name"].as_str().unwrap().to_owned(),
                i["Type"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_books_client_replay_sees_real_types_never_folders() {
    let w = world();
    let s = seed(&w);
    let t = w.login("alice").await;
    let book = ("Story".to_owned(), "Book".to_owned());
    let audio = ("Big Book".to_owned(), "AudioBook".to_owned());

    let views = ok(&w, &t, "/UserViews").await;
    let v = views["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["Name"] == "Buecher")
        .expect("books view");
    assert_eq!(v["CollectionType"], "books");

    let all = types_of(&ok(&w, &t, &format!("/Items?ParentId={}", s.lib)).await);
    assert!(all.contains(&book) && all.contains(&audio), "{all:?}");
    let only = types_of(
        &ok(
            &w,
            &t,
            &format!("/Items?ParentId={}&IncludeItemTypes=AudioBook", s.lib),
        )
        .await,
    );
    assert_eq!(only, vec![audio.clone()]);

    // Follow-up 7: no book is a Folder in Latest, search or a recursive list without a parent.
    let latest: Value = ok(&w, &t, &format!("/Items/Latest?ParentId={}", s.lib)).await;
    let names: Vec<(String, String)> = latest
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["Name"].as_str().unwrap().to_owned(),
                i["Type"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(names.contains(&book) && names.contains(&audio), "{names:?}");
    let hints = ok(&w, &t, "/Search/Hints?searchTerm=Story").await;
    let h = hints["SearchHints"].as_array().unwrap();
    assert!(
        h.iter()
            .any(|x| x["Name"] == "Story" && x["Type"] == "Book" && x["IsFolder"] == false),
        "{hints}"
    );
    let rec = types_of(&ok(&w, &t, "/Items?Recursive=true").await);
    assert!(
        rec.iter()
            .filter(|(n, _)| n == "Story" || n == "Big Book")
            .all(|(_, ty)| ty != "Folder"),
        "{rec:?}"
    );
    let excl = types_of(&ok(&w, &t, "/Items?Recursive=true&ExcludeItemTypes=Movie").await);
    assert!(
        excl.iter()
            .filter(|(n, _)| n == "Story" || n == "Big Book")
            .all(|(_, ty)| ty != "Folder"),
        "{excl:?}"
    );

    // Detail: summed runtime, author, media type, chapters over both parts.
    let d = ok(&w, &t, &format!("/Items/{}", s.audio)).await;
    assert_eq!(d["Type"], "AudioBook");
    assert_eq!(d["MediaType"], "Audio");
    assert_eq!(d["RunTimeTicks"], 7_200_000_000_i64);
    assert_eq!(d["Artists"][0], "Ann Author");
    let ch = d["Chapters"].as_array().unwrap();
    assert_eq!(ch.len(), 3, "{d}");
    assert_eq!(ch[2]["Name"], "Three");
    assert_eq!(ch[2]["StartPositionTicks"], 3_600_000_000_i64);
    let e = ok(&w, &t, &format!("/Items/{}", s.ebook)).await;
    assert_eq!(
        (
            e["Type"].as_str(),
            e["MediaType"].as_str(),
            e["IsFolder"].as_bool()
        ),
        (Some("Book"), Some("Book"), Some(false))
    );

    // Download of the e-book; ranged stream of an audiobook part.
    let r = w
        .send(get(&format!("/Items/{}/Download", s.ebook)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body.as_slice(), EPUB);
    let r = w
        .send(
            get(&format!("/Audio/{}/stream?static=true", s.audio))
                .token(&t)
                .header("range", "bytes=0-9"),
        )
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body.len(), 10);
    let r = w
        .send(
            get(&format!(
                "/Audio/{}/stream?static=true&MediaSourceId={}",
                s.audio, s.part1
            ))
            .token(&t)
            .header("range", "bytes=0-9"),
        )
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
}

#[tokio::test]
async fn audiobook_progress_counts_over_all_parts() {
    let w = world();
    let s = seed(&w);
    let t = w.login("alice").await;
    let post = |uri: &str, body: Value| get(uri).method(Method::POST).token(&t).json(body);
    // 400 s of 720 s: beyond the first part (360 s), so a runtime of the first file alone would call it played.
    let r = w
        .send(post(
            "/Sessions/Playing",
            json!({"ItemId": s.audio, "PositionTicks": 0}),
        ))
        .await;
    assert!(r.status.is_success(), "{:?}", r.status);
    let r = w
        .send(post(
            "/Sessions/Playing/Progress",
            json!({"ItemId": s.audio, "PositionTicks": 4_000_000_000_i64}),
        ))
        .await;
    assert!(r.status.is_success());
    let r = w
        .send(post(
            "/Sessions/Playing/Stopped",
            json!({"ItemId": s.audio, "PositionTicks": 4_000_000_000_i64}),
        ))
        .await;
    assert!(r.status.is_success());
    let d = ok(&w, &t, &format!("/Items/{}", s.audio)).await;
    assert_eq!(
        d["UserData"]["PlaybackPositionTicks"], 4_000_000_000_i64,
        "{d}"
    );
    assert_eq!(d["UserData"]["Played"], false);
    // The e-book: read / unread through the played route.
    let r = w
        .send(
            get(&format!("/UserPlayedItems/{}", s.ebook))
                .method(Method::POST)
                .token(&t),
        )
        .await;
    assert!(r.status.is_success(), "{:?}", r.status);
    let e = ok(&w, &t, &format!("/Items/{}", s.ebook)).await;
    assert_eq!(e["UserData"]["Played"], true);
}

/// The server as it ships: a library of books or photos stays in the database but is shown to nobody. The library
/// decides, so a clip inside a photo library is out of search and "continue watching" as well.
#[tokio::test]
async fn books_and_photos_are_shown_nowhere_but_stay() {
    let w = world_with(Core::without_books_and_photos);
    let s = seed(&w);
    let root = w.root.join("photos");
    std::fs::create_dir_all(&root).unwrap();
    let photos = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Fotos".into(),
            kind: LibraryKind::Photos,
            roots: vec![root.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let dir = DirRef {
        library: photos.id,
        abs_path: root,
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let clip = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            photos.id,
            ItemKind::Video,
            "Strandclip",
            "name:video:strandclip",
            None::<ParentRef>,
            None,
            vec![file(&dir, "Strandclip.mkv", 1000)],
        )],
    )
    .unwrap()[0];
    let t = w.login("alice").await;
    // Both the clip and a film were started: only the film may come back.
    for id in [clip, w.movie] {
        let r = w
            .send(
                get(&format!("/UserItems/{id}/UserData"))
                    .method(Method::POST)
                    .token(&t)
                    .json(json!({"PlaybackPositionTicks": 300_000_000_i64})),
            )
            .await;
        assert!(r.status.is_success(), "{:?}", r.status);
    }
    let hidden = [s.lib, s.ebook, s.audio, photos.id, clip].map(|i| i.to_string());
    let clean = |what: &str, v: &Value| {
        let text = v.to_string();
        for id in &hidden {
            assert!(!text.contains(id.as_str()), "{what} shows {id}: {text}");
        }
    };

    for uri in [
        "/UserViews",
        "/Items",
        "/Items?Recursive=true",
        "/Items/Latest",
    ] {
        clean(uri, &ok(&w, &t, uri).await);
    }
    for word in ["Story", "Big Book", "Strandclip"] {
        let q = word.replace(' ', "%20");
        for uri in [
            format!("/Search/Hints?searchTerm={q}"),
            format!("/Items?Recursive=true&searchTerm={q}"),
        ] {
            clean(&uri, &ok(&w, &t, &uri).await);
        }
    }
    let resume = ok(&w, &t, "/UserItems/Resume").await;
    clean("resume", &resume);
    assert!(
        resume.to_string().contains(&w.movie.to_string()),
        "the film is still there: {resume}"
    );
    // A client that kept the old id finds an empty shelf, not somebody else's.
    let kept = ok(&w, &t, &format!("/Items?ParentId={}", s.lib)).await;
    assert_eq!(kept["Items"], json!([]));

    let me = w.core.authenticate(&t, None).unwrap();
    let home = w.core.home(&me, 20).unwrap();
    assert!(!home.latest.is_empty());
    assert!(
        home.latest
            .iter()
            .all(|(l, _)| l.id != s.lib && l.id != photos.id)
    );
    assert!(home.continue_watching.iter().all(|v| v.row.id != clip));
    let batch = w.core.sync(&me, None, 1000).unwrap();
    assert!(!batch.changes.is_empty());
    for c in &batch.changes {
        match c {
            SyncChange::Item(r) => assert!(r.library_id != s.lib && r.library_id != photos.id),
            SyncChange::Library(l) => assert!(l.id != s.lib && l.id != photos.id),
            SyncChange::UserData { item, .. } => assert_ne!(*item, clip),
            _ => {}
        }
    }

    // Nothing is lost: the administrator's list, the titles and the place in the clip are there.
    let all = w.core.allowed_libraries(&me).unwrap();
    assert!(all.iter().any(|l| l.id == s.lib) && all.iter().any(|l| l.id == photos.id));
    assert!(ItemRepo::by_id(&w.repos, s.audio).unwrap().is_some());
    let d = ok(&w, &t, &format!("/Items/{clip}")).await;
    assert_eq!(d["UserData"]["PlaybackPositionTicks"], 300_000_000_i64);
}
