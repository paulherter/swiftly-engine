//! The top of the library as Jellyfin apps see it: the views with "Collections", the root folder,
//! the way up from an item, and the small answers the apps read around them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::http::Method;
use engine_domain::*;
use serde_json::{Value, json};

use crate::common::*;

/// The world with one box set around the film, in the film library.
fn with_box_set() -> (World, Id) {
    let meta = Arc::new(engine_testkit::FakeCollections::default());
    let m = Arc::clone(&meta);
    let w = world_with(move |c| c.with_meta(m));
    meta.attach(w.repos.clone());
    let set = item(
        w.lib_movies,
        ItemKind::Collection,
        "A Set",
        "set:1",
        None,
        None,
        vec![],
    );
    let id = ItemRepo::upsert_batch(&w.repos, vec![set]).unwrap()[0];
    meta.seed(id, vec![w.movie]);
    (w, id)
}

async fn ask(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, 200, "{uri}");
    r.json()
}

fn names(v: &Value) -> Vec<String> {
    let list = v["Items"].as_array().or(v.as_array()).unwrap();
    list.iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn box_sets_have_their_own_view_and_stand_for_their_films() {
    let (w, _) = with_box_set();
    let t = w.login("alice").await;
    let views = ask(&w, &t, "/UserViews").await;
    let view = views["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["CollectionType"] == "boxsets")
        .expect("a view for the box sets")
        .clone();
    let id = view["Id"].as_str().unwrap();
    assert_eq!(
        names(&ask(&w, &t, &format!("/Items?ParentId={id}")).await),
        ["A Set"]
    );
    assert_eq!(
        ask(&w, &t, &format!("/Items/{id}")).await["Type"],
        "CollectionFolder"
    );
    let lib = w.lib_movies;
    for q in ["", "&Recursive=true"] {
        // A list of films has the film; a list of everything has the set in the film's place, never both.
        for (kinds, name) in [("&IncludeItemTypes=Movie", "Movie"), ("", "A Set")] {
            let v = ask(&w, &t, &format!("/Items?ParentId={lib}{q}{kinds}")).await;
            assert_eq!(names(&v), [name], "{q}{kinds}");
            assert_eq!(v["TotalRecordCount"], 1);
        }
    }
    // Asked for box sets only, the parent does not matter (Kodi asks per library).
    let uri = format!(
        "/Items?ParentId={}&Recursive=true&IncludeItemTypes=BoxSet",
        w.lib_shows
    );
    assert_eq!(names(&ask(&w, &t, &uri).await), ["A Set"]);
    // Without a box set there is no such view.
    let w = world();
    let t = w.login("alice").await;
    let v = ask(&w, &t, "/UserViews").await;
    assert!(!v.to_string().contains("boxsets"), "{v}");
}

#[tokio::test]
async fn items_at_the_root_are_the_views() {
    let (w, _) = with_box_set();
    let t = w.login("alice").await;
    let views = names(&ask(&w, &t, "/UserViews").await);
    assert!(views.contains(&"Shows".to_owned()));
    let root = ask(&w, &t, "/Items/Root").await;
    assert_eq!(root["Type"], "UserRootFolder");
    let root = root["Id"].as_str().unwrap().to_owned();
    for uri in [
        "/Items".to_owned(),
        format!("/Users/{}/Items", w.alice),
        "/Items?Recursive=false&IncludeItemTypes=CollectionFolder".into(),
        format!("/Items?ParentId={root}"),
    ] {
        assert_eq!(names(&ask(&w, &t, &uri).await), views, "{uri}");
    }
    let v = ask(&w, &t, "/Items?StartIndex=1&Limit=1").await;
    assert_eq!(names(&v), views[1..2]);
    assert_eq!(v["TotalRecordCount"], views.len());
    // Recursive from the root is every title.
    let v = ask(&w, &t, &format!("/Items?ParentId={root}&Recursive=true")).await;
    assert!(names(&v).contains(&"Pilot".to_owned()), "{v}");
}

#[tokio::test]
async fn ancestors_lead_up_to_the_root() {
    let (w, set) = with_box_set();
    let t = w.login("alice").await;
    let up = |id: Id| format!("/Items/{id}/Ancestors");
    let v = ask(&w, &t, &up(w.ep1)).await;
    assert_eq!(names(&v), ["Season 1", "Show", "Shows", "Media Folders"]);
    assert_eq!(v[2]["Type"], "CollectionFolder");
    let v = ask(&w, &t, &up(w.movie)).await;
    assert_eq!(names(&v), ["Movies", "Media Folders"]);
    let v = ask(&w, &t, &up(set)).await;
    assert_eq!(names(&v), ["Collections", "Media Folders"]);
    let v = ask(&w, &t, &up(w.lib_movies)).await;
    assert_eq!(names(&v), ["Media Folders"]);
    // Somebody who may not see the item learns nothing.
    let bob = w.login("bob").await;
    let r = w.send(get(&up(w.ep1)).token(&bob)).await;
    assert_eq!(r.status, 404);
}

#[tokio::test]
async fn a_film_has_an_empty_mix() {
    let w = world();
    let t = w.login("alice").await;
    let v = ask(&w, &t, &format!("/Items/{}/InstantMix?limit=20", w.movie)).await;
    assert_eq!(v["TotalRecordCount"], 0);
}

#[tokio::test]
async fn an_imported_person_can_save_display_preferences() {
    let w = world();
    let old = Id::from_hex("0a1b2c3d4e5f60718293a4b5c6d7e8f9").unwrap();
    assert!(w.repos.add_alias(w.alice, old, "jellyfin", 1).unwrap());
    let t = w.login("alice").await;
    let uri = format!("/DisplayPreferences/usersettings?userId={old}&client=androidtv");
    let r = w
        .send(
            get(&uri)
                .method(Method::POST)
                .token(&t)
                .json(json!({"SortBy": "PremiereDate"})),
        )
        .await;
    assert_eq!(r.status, 204);
    assert_eq!(ask(&w, &t, &uri).await["SortBy"], "PremiereDate");
}

#[tokio::test]
async fn years_and_tags_of_every_kind() {
    let w = world();
    let t = w.login("alice").await;
    let mut late = item(
        w.lib_shows,
        ItemKind::Episode,
        "Late",
        "series:1:s1e3",
        Some(ParentRef::Existing(w.season1)),
        None,
        vec![],
    );
    late.year = Some(2023);
    ItemRepo::upsert_batch(&w.repos, vec![late]).unwrap();
    w.repos.set_tags(w.movie, &["space", "Heist"]);
    assert_eq!(names(&ask(&w, &t, "/Years").await), ["2020", "2023"]);
    let v = ask(&w, &t, "/Items/Filters").await;
    assert_eq!(v["Years"], json!([2020, 2023]));
    assert_eq!(v["Tags"], json!(["Heist", "space"]));
    let v = ask(&w, &t, "/Items/Filters2?IncludeItemTypes=Series").await;
    assert_eq!(v["Tags"], json!([]));
}

#[tokio::test]
async fn a_filter_id_that_is_no_id_matches_nothing() {
    let w = world();
    let t = w.login("alice").await;
    let v = ask(&w, &t, "/Items?Ids=nope").await;
    assert!(names(&v).is_empty());
    let v = ask(&w, &t, &format!("/Items?Ids=nope,{}", w.movie)).await;
    assert_eq!(names(&v), ["Movie"]);
}

#[tokio::test]
async fn any_person_reads_the_encoding_switches() {
    let w = world();
    let t = w.login("bob").await;
    let v = ask(&w, &t, "/System/Configuration/encoding").await;
    assert_eq!(v["EnableFallbackFont"], false);
    let r = w.send(get("/System/Configuration/network").token(&t)).await;
    assert_eq!(r.status, 404);
}
