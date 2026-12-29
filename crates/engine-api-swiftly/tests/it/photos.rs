//! Photo lists carry the date taken; `GET /items/{id}/photo` has the camera and place data.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::StatusCode;
use common::{get, item, world};
use engine_domain::{
    DirRef, DirRepo, FileKind, FileUpsert, ItemKind, ItemRepo, LibraryKind, LibraryRepo, MusicTags,
    NewLibrary, ParentRef, PhotoExif, Tier1Info,
};

#[tokio::test]
async fn photo_lists_carry_the_date_taken_and_the_photo_route_the_exif_data() {
    let w = world();
    let t = w.login("alice").await;
    let root = w.root.join("photos");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.jpg"), b"x").unwrap();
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
        abs_path: root,
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let exif = PhotoExif {
        taken_ms: Some(1_622_903_400_000),
        make: Some("Acme".into()),
        model: Some("X1".into()),
        orientation: Some(6),
        width: Some(400),
        height: Some(300),
        exposure_time: Some(0.004),
        focal_length: Some(35.0),
        aperture: Some(1.8),
        iso: Some(200),
        latitude: Some(48.1374),
        longitude: Some(11.5755),
        ..Default::default()
    };
    let f = FileUpsert {
        dir: dir.clone(),
        name: "a.jpg".into(),
        size: 1,
        mtime_ns: 5,
        created_ms: None,
        inode: None,
        kind: FileKind::Image,
        part_no: None,
        version_label: None,
        probe_tier: 1,
        media: Some(Tier1Info {
            container: "jpeg".into(),
            duration_ms: None,
            bitrate: None,
            streams: Vec::new(),
            tags: Some(MusicTags {
                exif: Some(exif),
                ..Default::default()
            }),
        }),
        existing_file: None,
    };
    let mut up = item(
        lib.id,
        ItemKind::Photo,
        "a",
        "photo:a",
        None::<ParentRef>,
        None,
        vec![f],
    );
    up.premiere_at = Some(1_622_903_400_000);
    up.provider_ids.clear();
    let ids = ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap();

    let list = w
        .send(get(&format!("/items?libraryId={}&kind=photo", lib.id)).token(&t))
        .await;
    assert_eq!(list.status, StatusCode::OK);
    let j = list.json();
    assert_eq!(j["items"][0]["premiereAt"], 1_622_903_400_000_i64, "{j}");

    let r = w
        .send(get(&format!("/items/{}/photo", ids[0])).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let p = r.json();
    assert_eq!(p["takenAt"], 1_622_903_400_000_i64);
    assert_eq!(p["cameraModel"], "X1");
    assert_eq!(p["iso"], 200);
    assert_eq!(p["aperture"], 1.8);
    assert_eq!(p["focalLength"], 35.0);
    assert_eq!(p["latitude"], 48.1374);
    assert_eq!(p["longitude"], 11.5755);
}
