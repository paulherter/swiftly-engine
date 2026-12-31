//! What the apps find: `/Items?searchTerm=`, `/Search/Hints` and `/Artists?searchTerm=` answer
//! like the search of the browser.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::*;
use serde_json::Value;

use crate::common::*;

fn names(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

async fn ask(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, 200, "{uri}");
    r.json()
}

fn add_in(w: &World, lib: Id, kind: ItemKind, title: &str, parent: Option<Id>) -> Id {
    let mut up = item(
        lib,
        kind,
        title,
        &format!("{}:{title}", kind.as_str()),
        parent.map(ParentRef::Existing),
        None,
        vec![],
    );
    up.provider_ids.clear();
    ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap()[0]
}

fn films(w: &World, titles: &[&str]) {
    for t in titles {
        add_in(w, w.lib_movies, ItemKind::Movie, t, None);
    }
}

const FILMS: &str = "/Items?Recursive=true&IncludeItemTypes=Movie,Series&searchTerm=";

#[tokio::test]
async fn the_exact_title_is_first_and_never_cut_off() {
    let w = world();
    films(&w, &["A Boot", "Bootleg", "Das Boot", "Boot", "Boot Camp"]);
    let t = w.login("alice").await;
    let v = ask(&w, &t, &format!("{FILMS}boot&Limit=2")).await;
    assert_eq!(names(&v)[0], "Boot");
    assert_eq!(names(&v).len(), 2);
    assert_eq!(v["TotalRecordCount"], 5);
    // The pages follow each other, nothing twice and nothing missing.
    let mut all = Vec::new();
    for start in 0..5 {
        let v = ask(&w, &t, &format!("{FILMS}boot&Limit=1&StartIndex={start}")).await;
        assert_eq!(v["TotalRecordCount"], 5, "page {start}");
        all.extend(names(&v));
    }
    assert_eq!(all, names(&ask(&w, &t, &format!("{FILMS}boot")).await));
    all.sort();
    assert_eq!(all, ["A Boot", "Boot", "Boot Camp", "Bootleg", "Das Boot"]);
    // An app that names an order gets that order.
    let v = ask(&w, &t, &format!("{FILMS}boot&SortBy=SortName")).await;
    assert_eq!(names(&v)[0], "A Boot");
    assert_eq!(v["TotalRecordCount"], 5);
    let v = ask(&w, &t, "/Search/Hints?searchTerm=boot&Limit=1").await;
    assert_eq!(v["SearchHints"][0]["Name"], "Boot");
    assert_eq!(v["TotalRecordCount"], 5);
}

#[tokio::test]
async fn umlauts_signs_and_small_mistakes_are_understood() {
    let w = world();
    films(&w, &["Schöne Bescherung", "Spider-Man", "Interstellar"]);
    let t = w.login("alice").await;
    for (q, want) in [
        ("schoene", "Schöne Bescherung"),
        ("schone", "Schöne Bescherung"),
        ("spider%20man", "Spider-Man"),
        ("spiderman", "Spider-Man"),
        ("intersteller", "Interstellar"),
    ] {
        assert_eq!(names(&ask(&w, &t, &format!("{FILMS}{q}")).await), [want]);
        let v = ask(&w, &t, &format!("/Search/Hints?searchTerm={q}")).await;
        assert_eq!(v["SearchHints"][0]["Name"], want, "{q}");
    }
}

/// An app asks for each kind on its own: a guess must not stand beside what was meant.
#[tokio::test]
async fn no_guess_when_another_kind_is_written_like_this() {
    let w = world();
    let artist = add_in(&w, w.lib_movies, ItemKind::Artist, "Queen", None);
    let album = add_in(&w, w.lib_movies, ItemKind::Album, "Jazz", Some(artist));
    add_in(&w, w.lib_movies, ItemKind::Track, "Queer", Some(album));
    let t = w.login("alice").await;
    let songs = "/Items?Recursive=true&IncludeItemTypes=Audio&searchTerm=";
    let v = ask(&w, &t, &format!("{songs}queen")).await;
    assert!(names(&v).is_empty(), "{v}");
    let v = ask(&w, &t, &format!("{songs}queeer")).await;
    assert_eq!(names(&v), ["Queer"]);
}

#[tokio::test]
async fn artists_come_by_closeness_too() {
    let w = world();
    for n in ["A Beck Band", "Beck", "Beckett", "Die Ärzte"] {
        let artist = add_in(&w, w.lib_movies, ItemKind::Artist, n, None);
        let album = add_in(&w, w.lib_movies, ItemKind::Album, "Album", Some(artist));
        add_in(&w, w.lib_movies, ItemKind::Track, "Song", Some(album));
    }
    let t = w.login("alice").await;
    for path in ["/Artists", "/Artists/AlbumArtists"] {
        let v = ask(&w, &t, &format!("{path}?searchTerm=beck&Limit=1")).await;
        assert_eq!(names(&v), ["Beck"], "{path}");
        assert_eq!(v["TotalRecordCount"], 3, "{path}");
        let v = ask(&w, &t, &format!("{path}?searchTerm=aerzte")).await;
        assert_eq!(names(&v), ["Die Ärzte"], "{path}");
    }
}

/// The new way finds nothing a person may not see, and says nothing about it either.
#[tokio::test]
async fn a_limited_person_finds_only_their_own() {
    let w = world();
    add_in(&w, w.lib_private, ItemKind::Movie, "Boot", None);
    films(&w, &["Boote"]);
    let t = w.login("bob").await;
    let v = ask(&w, &t, &format!("{FILMS}boot")).await;
    assert_eq!(names(&v), ["Boote"]);
    assert_eq!(v["TotalRecordCount"], 1);
    for q in ["secret", "secrret"] {
        let v = ask(&w, &t, &format!("{FILMS}{q}")).await;
        assert_eq!(v["TotalRecordCount"], 0, "{q}");
        let v = ask(&w, &t, &format!("/Search/Hints?searchTerm={q}")).await;
        assert_eq!(v["TotalRecordCount"], 0, "{q}");
    }
    // Inside one library, as the app asks when others are switched off.
    let t = w.login("alice").await;
    let v = ask(&w, &t, &format!("{FILMS}boot&parentId={}", w.lib_movies)).await;
    assert_eq!(names(&v), ["Boote"]);
}
