//! IDENT-1: administrators re-match a title, edit fields and pick a provider picture. The fakes
//! record what the core hands to the metadata store and the provider; no network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::{
    Confidence, Id, Identifier, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo,
    MetaPatch, MetaRepo, NewLibrary, Numbers, ParentRef, Provider, RemoteHit, RemoteImage,
};
use serde_json::json;

use engine_domain::UserRepo;

use crate::common::*;

#[derive(Default)]
struct Rec {
    log: Mutex<Vec<String>>,
}

impl Rec {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl MetaRepo for Rec {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> engine_domain::Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_meta(
        &self,
        _: Id,
        p: MetaPatch,
        _: Vec<String>,
        _: i64,
    ) -> engine_domain::Result<Vec<String>> {
        let f = engine_domain::patch_fields(&p);
        self.log.lock().unwrap().push(format!(
            "edit {} title={:?} year={:?} overview={:?} genres={:?} rating={:?} sort={:?}",
            f.join(","),
            p.title,
            p.year,
            p.overview,
            p.genres,
            p.community_rating,
            p.sort_title
        ));
        Ok(f)
    }
    fn edit_music(
        &self,
        _: Id,
        e: engine_domain::MusicFieldEdit,
    ) -> engine_domain::Result<Vec<String>> {
        self.log.lock().unwrap().push(format!("music {e:?}"));
        Ok(vec![])
    }
    fn values(&self, _: Id, kind: &str) -> engine_domain::Result<Vec<String>> {
        Ok(if kind == "genre" {
            vec!["Drama".into(), "Crime".into()]
        } else {
            vec![]
        })
    }
    fn people(&self, _: Id) -> engine_domain::Result<Vec<engine_domain::PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> engine_domain::Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> engine_domain::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Ident {
    log: Mutex<Vec<String>>,
}

impl Ident {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Identifier for Ident {
    fn search(
        &self,
        kind: &str,
        name: &str,
        year: Option<i32>,
    ) -> engine_domain::Result<Vec<RemoteHit>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("search {kind} {name} {year:?}"));
        Ok(vec![RemoteHit {
            provider: Provider::Tmdb,
            external_id: "603".into(),
            title: "The Matrix".into(),
            year: Some(1999),
            overview: Some("A hacker.".into()),
            kind: None,
        }])
    }
    fn identify(&self, item: Id, _: Provider, ext: &str) -> engine_domain::Result<()> {
        self.log
            .lock()
            .unwrap()
            .push(format!("identify {item} {ext}"));
        Ok(())
    }
    fn remote_images(&self, _: Id, kind: &str) -> engine_domain::Result<Vec<RemoteImage>> {
        self.log.lock().unwrap().push(format!("images {kind}"));
        Ok(vec![RemoteImage {
            kind: "primary".into(),
            url: "https://image.tmdb.org/t/p/original/a.jpg".into(),
            thumb_url: "https://image.tmdb.org/t/p/w342/a.jpg".into(),
            width: Some(2000),
            height: Some(3000),
            language: Some("en".into()),
            rating: Some(5.5),
            votes: Some(10),
        }])
    }
    fn set_remote_image(&self, _: Id, kind: &str, url: &str) -> engine_domain::Result<()> {
        self.log.lock().unwrap().push(format!("set {kind} {url}"));
        Ok(())
    }
}

#[tokio::test]
async fn update_edits_only_what_changed_and_remote_images_follow_jellyfin() {
    let (rec, ident) = (Arc::new(Rec::default()), Arc::new(Ident::default()));
    let (r2, i2) = (Arc::clone(&rec), Arc::clone(&ident));
    let w = world_with(move |c| c.with_meta(r2).with_identifier(i2));
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let (tok, bob) = (w.login("alice").await, w.login("bob").await);
    let uri = format!("/Items/{}", w.movie);

    // The whole item comes back from the dashboard; only the overview differs from the stored one.
    let body = json!({"Id": w.movie.to_string(), "Name": "Movie", "Overview": "My text",
        "Genres": ["Drama", "Crime"], "CommunityRating": 8.0, "LockedFields": []});
    let r = w
        .send(
            get(&uri)
                .method(Method::POST)
                .token(&bob)
                .json(body.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&uri).method(Method::POST).token(&tok).json(body))
        .await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let l = rec.log();
    assert_eq!(l.len(), 1);
    assert!(
        l[0].starts_with("edit overview,community_rating "),
        "{}",
        l[0]
    );
    // Nothing differs: nothing written.
    let r = w
        .send(
            get(&uri)
                .method(Method::POST)
                .token(&tok)
                .json(json!({"Name": "Movie", "Genres": ["Drama", "Crime"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.log().len(), 1);
    // GET still answers the item.
    assert_eq!(w.send(get(&uri).token(&tok)).await.status, StatusCode::OK);

    let r = w
        .send(get(&format!("{uri}/RemoteImages?type=Primary&limit=5")).token(&tok))
        .await;
    let j = r.json();
    assert_eq!(j["Images"][0]["ProviderName"], "TheMovieDb");
    assert_eq!(j["Images"][0]["Type"], "Primary");
    assert_eq!(
        j["Images"][0]["Url"],
        "https://image.tmdb.org/t/p/original/a.jpg"
    );
    assert_eq!(
        (j["TotalRecordCount"].clone(), j["Providers"][0].clone()),
        (json!(1), json!("TheMovieDb"))
    );
    let r = w
        .send(get(format!("{uri}/RemoteImages?type=Primary").as_str()).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&format!("{uri}/RemoteImages/Providers")).token(&tok))
        .await;
    assert_eq!(r.json()[0]["Name"], "TheMovieDb");

    let dl = format!(
        "{uri}/RemoteImages/Download?type=Primary&imageUrl=https%3A%2F%2Fimage.tmdb.org%2Ft%2Fp%2Foriginal%2Fa.jpg&providerName=TheMovieDb"
    );
    let r = w.send(get(&dl).method(Method::POST).token(&tok)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        ident.log().last().unwrap(),
        "set primary https://image.tmdb.org/t/p/original/a.jpg"
    );
    let r = w
        .send(
            get(&format!("{uri}/RemoteImages/Download?type=Nope&imageUrl=x"))
                .method(Method::POST)
                .token(&tok),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

fn music_node(lib: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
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
        year: None,
        premiere_at: None,
        numbers: (kind == ItemKind::Track).then_some(Numbers {
            season: Some(1),
            episode: Some(1),
            ..Numbers::default()
        }),
        confidence: Confidence::Optimistic,
        provider_ids: vec![],
        files: vec![],
    }
}

/// Dashboards send the whole item: the music fields (`AlbumArtists`, `Artists`, `IndexNumber`,
/// `ParentIndexNumber`) reach the core as hand edits, and values equal to the stored ones do not.
#[tokio::test]
async fn update_takes_the_music_fields_and_skips_unchanged_ones() {
    let rec = Arc::new(Rec::default());
    let r2 = Arc::clone(&rec);
    let w = world_with(move |c| c.with_meta(r2));
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![w.root.join("music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            music_node(lib.id, ItemKind::Artist, "Band", None),
            music_node(lib.id, ItemKind::Album, "Alb", Some(ParentRef::InBatch(0))),
            music_node(lib.id, ItemKind::Track, "Song", Some(ParentRef::InBatch(1))),
        ],
    )
    .unwrap();
    let (album, track) = (ids[1], ids[2]);
    let (tok, bob) = (w.login("alice").await, w.login("bob").await);
    let post = |id: Id, t: &str, body: serde_json::Value| {
        get(&format!("/Items/{id}"))
            .method(Method::POST)
            .token(t)
            .json(body)
    };

    let body = json!({"Name": "Alb", "AlbumArtists": [{"Name": "Other Band"}], "LockedFields": []});
    let r = w.send(post(album, &bob, body.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.log().is_empty());
    let r = w.send(post(album, &tok, body)).await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        rec.log(),
        [
            "music MusicFieldEdit { album_artist: Some(\"Other Band\"), disc: None, number: None, track_artist: None }"
        ]
    );

    let body = json!({"Name": "Song", "Artists": ["Guest"], "IndexNumber": 4, "ParentIndexNumber": 2,
        "LockedFields": []});
    let r = w.send(post(track, &tok, body)).await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        rec.log()[1],
        "music MusicFieldEdit { album_artist: None, disc: Some(2), number: Some(4), track_artist: Some(\"Guest\") }"
    );

    // The stored values again (disc 1, number 1, the album artist as artist): nothing is written.
    let body = json!({"Name": "Song", "Artists": ["Band"], "IndexNumber": 1, "ParentIndexNumber": 1,
        "LockedFields": []});
    let r = w.send(post(track, &tok, body)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(rec.log().len(), 2, "{:?}", rec.log());
}

/// An artist left without albums (a hand edit moved the last one away) is in no artist list.
#[tokio::test]
async fn artist_lists_leave_out_an_artist_without_albums() {
    let w = world_with(|c| c);
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![w.root.join("music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    ItemRepo::upsert_batch(
        &w.repos,
        vec![
            music_node(lib.id, ItemKind::Artist, "Band", None),
            music_node(lib.id, ItemKind::Album, "Alb", Some(ParentRef::InBatch(0))),
            music_node(lib.id, ItemKind::Track, "Song", Some(ParentRef::InBatch(1))),
            music_node(lib.id, ItemKind::Artist, "Lonely", None),
        ],
    )
    .unwrap();
    let tok = w.login("alice").await;
    for uri in ["/Artists", "/Artists/AlbumArtists"] {
        let r = w.send(get(uri).token(&tok)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        let j = r.json();
        let names: Vec<&str> = j["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["Name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Band"], "{uri}");
        assert_eq!(j["TotalRecordCount"], 1, "{uri}");
    }
}
