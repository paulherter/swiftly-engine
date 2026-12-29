#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Extras (trailers, featurettes ...) become items of kind `extra` under their movie or series,
//! never movies of their own.

use crate::common::*;
use engine_domain::{ExtraType, ItemKind, ItemQuery, ItemRepo, LibraryKind, extra_type_of};

fn extras_of(r: &Rig, parent: engine_domain::Id) -> Vec<(ExtraType, String)> {
    let mut v: Vec<(ExtraType, String)> = items(r, ItemKind::Extra)
        .into_iter()
        .filter(|e| e.parent_id == Some(parent) && e.missing_since.is_none())
        .map(|e| (extra_type_of(&e.logical_key).unwrap(), e.title))
        .collect();
    v.sort_by_key(|(k, t)| (*k, t.clone()));
    v
}

#[test]
fn movie_extras_hang_under_their_movie() {
    let r = rig();
    let t = Tmp::new("extras-movie");
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    t.file("Heat (1995)/trailers/Official Trailer.mkv", b"t");
    t.file("Heat (1995)/Behind The Scenes/Making Of.mkv", b"b");
    t.file("Heat (1995)/extras/Cut Scene.mkv", b"e");
    t.file("Heat (1995)/Heat (1995)-trailer.mkv", b"u");
    t.file("Alien (1979)/Alien (1979).mkv", b"y");
    t.file("Alien (1979)/Featurettes/Design.mkv", b"f");
    library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let movies = items(&r, ItemKind::Movie);
    assert_eq!(movies.len(), 2, "extras never become movies");
    let heat = movies.iter().find(|m| m.title == "Heat").unwrap();
    let alien = movies.iter().find(|m| m.title == "Alien").unwrap();
    assert_eq!(
        extras_of(&r, heat.id),
        vec![
            (ExtraType::Trailer, "Heat (1995)-trailer".to_owned()),
            (ExtraType::Trailer, "Official Trailer".to_owned()),
            (ExtraType::BehindTheScenes, "Making Of".to_owned()),
            (ExtraType::Other, "Cut Scene".to_owned()),
        ]
    );
    assert_eq!(
        extras_of(&r, alien.id),
        vec![(ExtraType::Featurette, "Design".to_owned())]
    );
    // every extra has its file and is probed like a movie
    for e in items(&r, ItemKind::Extra) {
        assert_eq!(e.files.len(), 1, "{}", e.title);
    }
    // a plain library query never returns them
    let page = ItemRepo::query(
        &r.repos,
        &ItemQuery {
            limit: 100,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    assert!(page.items.iter().all(|i| i.kind != ItemKind::Extra));
    assert_eq!(page.total, Some(2));

    // a rescan changes nothing
    let ids: Vec<_> = items(&r, ItemKind::Extra).iter().map(|e| e.id).collect();
    r.scanner.scan_all().remove(0).unwrap();
    let mut again: Vec<_> = items(&r, ItemKind::Extra).iter().map(|e| e.id).collect();
    let mut ids = ids;
    ids.sort();
    again.sort();
    assert_eq!(ids, again);

    // an extras folder that appears later (the movie folder itself unchanged) finds its movie
    t.file("Alien (1979)/trailers/Teaser.mkv", b"z");
    r.scanner.scan_all().remove(0).unwrap();
    assert_eq!(extras_of(&r, alien.id).len(), 2);

    // a vanished extra goes missing, its movie stays
    std::fs::remove_file(t.0.join("Heat (1995)/extras/Cut Scene.mkv")).unwrap();
    r.scanner.scan_all().remove(0).unwrap();
    assert_eq!(extras_of(&r, heat.id).len(), 3);
    let heat_now = ItemRepo::by_id(&r.repos, heat.id).unwrap().unwrap();
    assert!(heat_now.missing_since.is_none());
}

#[test]
fn series_extras_hang_under_the_series() {
    let r = rig();
    let t = Tmp::new("extras-show");
    t.file(
        "The Show (2010)/Season 1/The Show - S01E01 - Pilot.mkv",
        b"1",
    );
    t.file("The Show (2010)/extras/Bloopers.mkv", b"b");
    t.file("The Show (2010)/trailers/Season Trailer.mkv", b"t");
    library(&r, LibraryKind::Shows, &[&t.0]);
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(items(&r, ItemKind::Series).len(), 1);
    assert_eq!(items(&r, ItemKind::Episode).len(), 1);
    let series = items(&r, ItemKind::Series).remove(0);
    assert_eq!(
        extras_of(&r, series.id),
        vec![
            (ExtraType::Trailer, "Season Trailer".to_owned()),
            (ExtraType::Other, "Bloopers".to_owned()),
        ]
    );
}
