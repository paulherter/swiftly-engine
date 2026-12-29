//! Photo libraries over the Jellyfin routes: the view, album and photo browsing a photo client
//! uses (`IncludeItemTypes=Photo,PhotoAlbum`, `ParentId`) and the Primary image of a photo.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::StatusCode;
use common::*;
use engine_domain::*;
use serde_json::Value;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50,
    0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn upsert(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("{kind:?}:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2021),
        premiere_at: Some(1_622_903_400_000),
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

async fn ok(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}");
    r.json()
}

#[tokio::test]
async fn photo_client_browses_albums_and_loads_the_primary_image() {
    let w = world();
    let root = w.root.join("photos");
    let dir_path = root.join("Urlaub");
    std::fs::create_dir_all(&dir_path).unwrap();
    std::fs::write(dir_path.join("a.png"), PNG).unwrap();
    let lib = LibraryRepo::create(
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
        library: lib.id,
        abs_path: dir_path.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let mut photo = upsert(lib.id, ItemKind::Photo, "a", Some(ParentRef::InBatch(0)));
    photo.files.push(FileUpsert {
        dir,
        name: "a.png".into(),
        size: PNG.len() as u64,
        mtime_ns: 5,
        created_ms: None,
        inode: None,
        kind: FileKind::Image,
        part_no: None,
        version_label: None,
        probe_tier: 2,
        media: None,
        existing_file: None,
    });
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![upsert(lib.id, ItemKind::PhotoAlbum, "Urlaub", None), photo],
    )
    .unwrap();
    let (album, pic) = (ids[0], ids[1]);
    ImageRepo::set(
        &w.repos,
        ImageRow {
            id: Id::from_bytes([9; 16]),
            owner: ImageOwner::Item,
            owner_id: pic,
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: dir_path.join("a.png").to_string_lossy().into_owned(),
            width: Some(1),
            height: Some(1),
            blurhash: None,
            dominant_rgb: None,
            tag: "t1".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    let t = w.login("alice").await;

    let views = ok(&w, &t, "/UserViews").await;
    assert!(
        views["Items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["CollectionType"] == "homevideos")
    );

    // The library shows its albums; the album shows its photo.
    let top = ok(
        &w,
        &t,
        &format!(
            "/Items?ParentId={}&IncludeItemTypes=Photo,PhotoAlbum",
            lib.id
        ),
    )
    .await;
    assert_eq!(top["Items"].as_array().unwrap().len(), 1);
    assert_eq!(top["Items"][0]["Type"], "PhotoAlbum");
    assert_eq!(top["Items"][0]["IsFolder"], true);
    let inside = ok(
        &w,
        &t,
        &format!("/Items?ParentId={album}&IncludeItemTypes=Photo,PhotoAlbum"),
    )
    .await;
    let p = &inside["Items"][0];
    assert_eq!(p["Type"], "Photo");
    assert_eq!(p["MediaType"], "Photo");
    assert_eq!(p["IsFolder"], false);
    assert_eq!(p["ImageTags"]["Primary"], "t1");
    assert!(
        p["PremiereDate"]
            .as_str()
            .unwrap()
            .starts_with("2021-06-05")
    );

    // Everything below, by type.
    let all = ok(
        &w,
        &t,
        &format!(
            "/Items?ParentId={}&Recursive=true&IncludeItemTypes=Photo",
            lib.id
        ),
    )
    .await;
    assert_eq!(all["TotalRecordCount"], 1);

    // The Primary image is served (resized on request).
    let img = w
        .send(get(&format!("/Items/{pic}/Images/Primary?maxWidth=64")).token(&t))
        .await;
    assert_eq!(img.status, StatusCode::OK);
}

struct Seeded {
    lib: Id,
    album: Id,
    pic: Id,
    file: std::path::PathBuf,
}

/// One album with one photo (EXIF: orientation 6, 400 x 300, a camera) and a real file.
fn seed_photo(w: &World) -> Seeded {
    let root = w.root.join("photos2");
    let dir_path = root.join("Reise");
    std::fs::create_dir_all(&dir_path).unwrap();
    let file = dir_path.join("a.png");
    std::fs::write(&file, PNG).unwrap();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Fotos2".into(),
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
        library: lib.id,
        abs_path: dir_path,
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let mut photo = upsert(lib.id, ItemKind::Photo, "a", Some(ParentRef::InBatch(0)));
    photo.files.push(FileUpsert {
        dir,
        name: "a.png".into(),
        size: PNG.len() as u64,
        mtime_ns: 5,
        created_ms: None,
        inode: None,
        kind: FileKind::Image,
        part_no: None,
        version_label: None,
        probe_tier: 2,
        media: Some(Tier1Info {
            container: "png".into(),
            tags: Some(MusicTags {
                exif: Some(PhotoExif {
                    taken_ms: Some(1_622_903_400_000),
                    make: Some("Acme".into()),
                    model: Some("Cam 1".into()),
                    orientation: Some(6),
                    width: Some(400),
                    height: Some(300),
                    iso: Some(200),
                    ..PhotoExif::default()
                }),
                ..MusicTags::default()
            }),
            ..Tier1Info::default()
        }),
        existing_file: None,
    });
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![upsert(lib.id, ItemKind::PhotoAlbum, "Reise", None), photo],
    )
    .unwrap();
    Seeded {
        lib: lib.id,
        album: ids[0],
        pic: ids[1],
        file,
    }
}

#[tokio::test]
async fn photo_item_carries_exif_fields_swapped_for_rotation() {
    let w = world();
    let s = seed_photo(&w);
    let t = w.login("alice").await;
    let v = ok(
        &w,
        &t,
        &format!("/Items?ParentId={}&IncludeItemTypes=Photo", s.album),
    )
    .await;
    let p = &v["Items"][0];
    assert_eq!(
        (p["Width"].as_i64(), p["Height"].as_i64()),
        (Some(300), Some(400))
    );
    assert_eq!(p["PrimaryImageAspectRatio"].as_f64(), Some(0.75));
    assert_eq!(p["CameraMake"], "Acme");
    assert_eq!(p["CameraModel"], "Cam 1");
    assert_eq!(p["IsoSpeedRating"], 200);
    assert!(p["DateCreated"].as_str().unwrap().starts_with("2021-06-05"));
}

#[tokio::test]
async fn photo_original_downloads_and_deleting_removes_the_file_but_not_albums() {
    let w = common::world_that_deletes();
    let s = seed_photo(&w);
    let mut p = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    p.enable_content_deletion = true;
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
    let t = w.login("alice").await;
    let dl = w
        .send(get(&format!("/Items/{}/Download", s.pic)).token(&t))
        .await;
    assert_eq!(dl.status, StatusCode::OK);
    let st = w
        .send(get(&format!("/Videos/{}/stream?static=true", s.pic)).token(&t))
        .await;
    assert_eq!(st.status, StatusCode::OK);

    let del_album = w
        .send(
            get(&format!("/Items/{}", s.album))
                .method(axum::http::Method::DELETE)
                .token(&t),
        )
        .await;
    assert_eq!(del_album.status, StatusCode::BAD_REQUEST);
    assert!(s.file.exists());
    let del = w
        .send(
            get(&format!("/Items/{}", s.pic))
                .method(axum::http::Method::DELETE)
                .token(&t),
        )
        .await;
    assert!(del.status.is_success(), "{:?}", del.status);
    assert!(!s.file.exists(), "the image file goes with the photo");
    let _ = s.lib;
}

#[tokio::test]
async fn movie_inside_a_collection_stays_listed_with_exclude_types() {
    let w = world();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Filme".into(),
            kind: LibraryKind::Movies,
            roots: vec![w.root.join("filme")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    ItemRepo::upsert_batch(
        &w.repos,
        vec![
            upsert(lib.id, ItemKind::Collection, "Reihe", None),
            upsert(
                lib.id,
                ItemKind::Movie,
                "Teil 1",
                Some(ParentRef::InBatch(0)),
            ),
        ],
    )
    .unwrap();
    let t = w.login("alice").await;
    let v = ok(
        &w,
        &t,
        &format!("/Items?ParentId={}&ExcludeItemTypes=Series", lib.id),
    )
    .await;
    let names: Vec<&str> = v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"Teil 1"), "{names:?}");
}
