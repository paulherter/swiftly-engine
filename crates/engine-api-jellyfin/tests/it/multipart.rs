//! A film in two files (`Movie cd1.avi`, `Movie cd2.avi`): `PartCount` 2, the sources are the
//! parts in play order, and the runtime is both parts together.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use common::*;
use engine_domain::{DirRef, DirRepo, ItemKind, ItemRepo};

#[tokio::test]
async fn a_film_in_two_parts_has_part_count_ordered_sources_and_the_summed_runtime() {
    let w = world();
    let dir_path = w.root.join("movies/Parts Test (2020)");
    std::fs::create_dir_all(&dir_path).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: dir_path.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    // Stored in the wrong order on purpose: part 2 first.
    let files = [
        ("Parts Test cd2.mkv", 2u32, 30_000i64),
        ("Parts Test cd1.mkv", 1, 60_000),
    ]
    .into_iter()
    .map(|(name, no, ms)| {
        std::fs::write(dir_path.join(name), bytes_of(MOVIE_SIZE)).unwrap();
        let mut f = file(&dir, name, MOVIE_SIZE as u64);
        f.part_no = Some(no);
        f.media.as_mut().unwrap().duration_ms = Some(ms);
        f
    })
    .collect();
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_movies,
            ItemKind::Movie,
            "Parts Test",
            "movie:parts",
            None,
            None,
            files,
        )],
    )
    .unwrap();
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    let r = w
        .send(get(&format!("/Users/{uid}/Items/{}", ids[0])).token(&token))
        .await;
    let v = r.json();
    assert_eq!(v["PartCount"], 2, "{v}");
    assert_eq!(v["RunTimeTicks"], 900_000_000i64, "60 s + 30 s: {v}");
    let names: Vec<_> = v["MediaSources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["Name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Parts Test cd1", "Parts Test cd2"], "{v}");
}

/// A bitrate limit that only part 2 fits must not move part 2 in front of part 1: parts are no
/// alternatives (the Swiftly plan guards the same way).
#[tokio::test]
async fn a_low_limit_never_reorders_the_parts_of_a_film() {
    let w = world();
    let dir_path = w.root.join("movies/Parts Limit (2020)");
    std::fs::create_dir_all(&dir_path).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: dir_path.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let files = [
        ("Parts Limit cd1.mkv", 1u32, 10_900_000i64),
        ("Parts Limit cd2.mkv", 2, 2_500_000),
    ]
    .into_iter()
    .map(|(name, no, bps)| {
        std::fs::write(dir_path.join(name), bytes_of(MOVIE_SIZE)).unwrap();
        let mut f = file(&dir, name, MOVIE_SIZE as u64);
        f.part_no = Some(no);
        f.media.as_mut().unwrap().bitrate = Some(bps);
        f
    })
    .collect();
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_movies,
            ItemKind::Movie,
            "Parts Limit",
            "movie:parts-limit",
            None,
            None,
            files,
        )],
    )
    .unwrap();
    let t = w.login("alice").await;
    assert_eq!(
        crate::multi_version::source_ids(&w, &t, ids[0], 3_000_000).await,
        ["Parts Limit cd1", "Parts Limit cd2"]
    );
}
