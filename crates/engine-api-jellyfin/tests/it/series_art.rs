//! Series art on episodes and seasons (the fields Continue Watching reads), and a Latest row that
//! never lists one series twice.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use common::*;
use engine_domain::*;

fn img(owner: Id, kind: &str, tag: &str, n: u8) -> ImageRow {
    // The file must exist: a row without its file advertises no tag.
    let file = std::env::temp_dir().join("engine-capi-series-art.jpg");
    std::fs::write(&file, [0xff, 0xd8, 0xff, 0xd9]).unwrap();
    ImageRow {
        id: Id::from_bytes([n; 16]),
        owner: ImageOwner::Item,
        owner_id: owner,
        kind: kind.into(),
        idx: 0,
        source: "local".into(),
        path: file.to_string_lossy().into_owned(),
        width: Some(2),
        height: Some(3),
        blurhash: None,
        dominant_rgb: None,
        tag: tag.into(),
        fetched_at: 1,
    }
}

#[tokio::test]
async fn episodes_and_seasons_carry_the_series_art() {
    let w = world();
    for (n, (k, t)) in [
        ("primary", "sp"),
        ("backdrop", "sb"),
        ("thumb", "st"),
        ("logo", "sl"),
    ]
    .into_iter()
    .enumerate()
    {
        ImageRepo::set(&w.repos, img(w.series, k, t, 40 + n as u8)).unwrap();
    }
    ImageRepo::set(&w.repos, img(w.ep1, "primary", "ep", 50)).unwrap();
    let tok = w.login("alice").await;
    let ep = w
        .send(get(&format!("/Items/{}", w.ep1)).token(&tok))
        .await
        .json();
    assert_eq!(ep["ImageTags"]["Primary"], "ep");
    assert_eq!(ep["SeriesPrimaryImageTag"], "sp");
    assert_eq!(ep["ParentBackdropImageTags"][0], "sb");
    assert_eq!(
        ep["ParentBackdropItemId"],
        w.series.to_string().replace('-', "")
    );
    assert_eq!(ep["ParentThumbImageTag"], "st");
    assert_eq!(ep["ParentLogoImageTag"], "sl");
    let sid = w.series.to_string().replace('-', "");
    assert_eq!(ep["ParentLogoItemId"], sid);
    // The episode has its own Primary: no parent Primary is named.
    assert!(ep.get("ParentPrimaryImageTag").is_none());
    let se = w
        .send(get(&format!("/Items/{}", w.season1)).token(&tok))
        .await
        .json();
    assert_eq!(se["SeriesPrimaryImageTag"], "sp");
    // An episode without a Primary: clients fall back to the series picture.
    let ep2 = w
        .send(get(&format!("/Items/{}", w.ep2)).token(&tok))
        .await
        .json();
    assert!(ep2["ImageTags"].get("Primary").is_none());
    assert_eq!(ep2["ParentPrimaryImageTag"], "sp");
    assert_eq!(ep2["ParentPrimaryImageItemId"], sid);
    let sr = w
        .send(get(&format!("/Items/{}", w.series)).token(&tok))
        .await
        .json();
    assert_eq!(sr["ImageTags"]["Primary"], "sp");
    assert_eq!(sr["BackdropImageTags"][0], "sb");
}

#[tokio::test]
async fn latest_lists_a_series_once_across_libraries() {
    let w = world();
    let second = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Test".into(),
            kind: LibraryKind::Shows,
            roots: vec![w.root.join("shows")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let mk =
        |kind, title: &str, key: &str, parent: Option<ParentRef>, n: Option<Numbers>| ItemUpsert {
            library: second.id,
            kind,
            parent,
            existing: None,
            logical_key: key.into(),
            content_key: format!("ck:{key}"),
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: None,
            premiere_at: None,
            numbers: n,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        };
    let nums = |e| {
        Some(Numbers {
            season: Some(1),
            episode: e,
            ..Numbers::default()
        })
    };
    ItemRepo::upsert_batch(
        &w.repos,
        vec![
            mk(ItemKind::Series, "SHOW", "dup:1", None, None),
            mk(
                ItemKind::Season,
                "Season 1",
                "dup:1:s1",
                Some(ParentRef::InBatch(0)),
                nums(None),
            ),
            mk(
                ItemKind::Episode,
                "Pilot",
                "dup:1:s1e1",
                Some(ParentRef::InBatch(1)),
                nums(Some(1)),
            ),
        ],
    )
    .unwrap();
    let tok = w.login("alice").await;
    let all = w
        .send(get("/Items/Latest?IncludeItemTypes=Episode&GroupItems=true").token(&tok))
        .await
        .json();
    let names: Vec<String> = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["Type"] == "Series")
        .map(|i| i["Name"].as_str().unwrap().to_lowercase())
        .collect();
    assert_eq!(
        names.iter().filter(|n| *n == "show").count(),
        1,
        "{names:?}"
    );
    // inside one library the row is untouched
    let one = w
        .send(
            get(&format!(
                "/Items/Latest?ParentId={}&GroupItems=true",
                second.id
            ))
            .token(&tok),
        )
        .await
        .json();
    assert_eq!(one.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn items_lists_a_series_once_across_libraries() {
    let w = world();
    let second = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Test".into(),
            kind: LibraryKind::Shows,
            roots: vec![w.root.join("shows2")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let tok = w.login("alice").await;
    let first = w
        .send(get("/Items?IncludeItemTypes=Series&Recursive=true").token(&tok))
        .await
        .json();
    let title = first["Items"][0]["Name"].as_str().unwrap().to_owned();
    let tmdb = vec![(Provider::Tmdb, "4242".to_owned())];
    // The same series (same TMDB id) in a second library, and a different one with its own id.
    let mk = |title: &str, key: &str, ids: Vec<(Provider, String)>| ItemUpsert {
        library: second.id,
        kind: ItemKind::Series,
        parent: None,
        existing: None,
        logical_key: key.into(),
        content_key: format!("ck:{key}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: ids,
        files: vec![],
    };
    ItemRepo::upsert_batch(
        &w.repos,
        vec![
            mk(&title, "dupe:a", vec![]),
            mk("Other Show", "dupe:b", tmdb),
        ],
    )
    .unwrap();
    let r = w
        .send(
            get("/Items?IncludeItemTypes=Series&Recursive=true&SortBy=DateLastContentAdded&SortOrder=Descending")
                .token(&tok),
        )
        .await
        .json();
    let names: Vec<String> = r["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_lowercase())
        .collect();
    assert_eq!(
        names.iter().filter(|n| **n == title.to_lowercase()).count(),
        1,
        "{names:?}"
    );
    assert!(names.contains(&"other show".to_owned()), "{names:?}");
    assert_eq!(r["TotalRecordCount"], names.len());
    // Inside one library nothing is merged.
    let one = w
        .send(
            get(&format!(
                "/Items?ParentId={}&IncludeItemTypes=Series&Recursive=true",
                second.id
            ))
            .token(&tok),
        )
        .await
        .json();
    assert_eq!(one["Items"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_series_without_a_cover_borrows_its_first_episode_still() {
    let w = world();
    ImageRepo::set(&w.repos, img(w.ep1, "primary", "ep", 50)).unwrap();
    let tok = w.login("alice").await;
    let sr = w
        .send(get(&format!("/Items/{}", w.series)).token(&tok))
        .await
        .json();
    assert_eq!(sr["ImageTags"]["Primary"], "ep");
    // a series with a cover of its own keeps it
    ImageRepo::set(&w.repos, img(w.series, "primary", "sp", 40)).unwrap();
    let sr = w
        .send(get(&format!("/Items/{}", w.series)).token(&tok))
        .await
        .json();
    assert_eq!(sr["ImageTags"]["Primary"], "sp");
}
