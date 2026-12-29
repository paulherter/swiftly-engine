//! Extras (trailers, featurettes): listed under their movie or series, streamable, never part of
//! the library lists. Also the age limit inheriting the series rating for episodes.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::StatusCode;
use common::*;
use engine_domain::{
    Confidence, DirRef, DirRepo, ExtraType, FileKind, FileUpsert, Id, ItemKind, ItemRepo,
    ItemUpsert, ParentRef, Policy, UserRepo, extra_logical_key,
};

fn add_extra(w: &World, parent: Id, kind: ExtraType, title: &str, dir: &str, name: &str) -> Id {
    let parent_row = ItemRepo::by_id(&w.repos, parent).unwrap().unwrap();
    let abs = w.root.join(dir);
    std::fs::create_dir_all(&abs).unwrap();
    std::fs::write(abs.join(name), bytes_of(MOVIE_SIZE)).unwrap();
    let d = DirRef {
        library: parent_row.library_id,
        abs_path: abs,
    };
    DirRepo::upsert(&w.repos, &d, None, 0, 0, 0, 1).unwrap();
    let logical = extra_logical_key(kind, &parent_row.content_key, title);
    ItemRepo::upsert_batch(
        &w.repos,
        vec![ItemUpsert {
            library: parent_row.library_id,
            kind: ItemKind::Extra,
            parent: Some(ParentRef::Existing(parent)),
            existing: None,
            content_key: logical.clone(),
            logical_key: logical,
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![FileUpsert {
                dir: d,
                name: name.into(),
                size: MOVIE_SIZE as u64,
                mtime_ns: 5,
                created_ms: None,
                inode: None,
                kind: FileKind::Video,
                part_no: None,
                version_label: None,
                probe_tier: 0,
                media: None,
                existing_file: None,
            }],
        }],
    )
    .unwrap()[0]
}

#[tokio::test]
async fn extras_are_listed_under_their_parent_and_play_but_stay_out_of_libraries() {
    let w = world();
    let trailer = add_extra(
        &w,
        w.movie,
        ExtraType::Trailer,
        "Movie",
        "movies/trailers",
        "t.mkv",
    );
    let making = add_extra(
        &w,
        w.movie,
        ExtraType::Featurette,
        "Making of",
        "movies/extras",
        "m.mkv",
    );
    let show_extra = add_extra(
        &w,
        w.series,
        ExtraType::BehindTheScenes,
        "Set",
        "shows/extras",
        "s.mkv",
    );
    let tok = w.login("alice").await;
    let uid = w.alice;
    let (movie, series) = (w.movie, w.series);

    for path in [
        format!("/Items/{movie}/LocalTrailers"),
        format!("/Users/{uid}/Items/{movie}/LocalTrailers"),
    ] {
        let r = w.send(get(&path).token(&tok)).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        let j = r.json();
        assert_eq!(j.as_array().unwrap().len(), 1, "{path}");
        assert_eq!(j[0]["Id"], trailer.to_string().as_str());
        assert_eq!(j[0]["Type"], "Trailer");
        assert_eq!(j[0]["ExtraType"], "Trailer");
        assert_eq!(j[0]["ParentId"], movie.to_string().as_str());
    }
    for path in [
        format!("/Items/{movie}/SpecialFeatures"),
        format!("/Users/{uid}/Items/{movie}/SpecialFeatures"),
    ] {
        let j = w.send(get(&path).token(&tok)).await.json();
        assert_eq!(j.as_array().unwrap().len(), 1, "{path}");
        assert_eq!(j[0]["Id"], making.to_string().as_str());
        assert_eq!(j[0]["Type"], "Video");
        assert_eq!(j[0]["ExtraType"], "Featurette");
        assert_eq!(j[0]["Name"], "Making of");
    }
    let j = w
        .send(get(&format!("/Items/{series}/SpecialFeatures")).token(&tok))
        .await
        .json();
    assert_eq!(j[0]["Id"], show_extra.to_string().as_str());

    // the counts in the item DTO
    let j = w
        .send(get(&format!("/Items/{movie}?userId={uid}")).token(&tok))
        .await
        .json();
    assert_eq!(j["LocalTrailerCount"], 1);
    assert_eq!(j["SpecialFeatureCount"], 1);
    assert_eq!(j["ChildCount"], 0);

    // never a library item: not in the recursive list, not found by search, not a child
    for path in [
        format!("/Items?userId={uid}&Recursive=true"),
        format!("/Items?userId={uid}&Recursive=true&searchTerm=making"),
        format!("/Items?userId={uid}&ParentId={series}&Recursive=true"),
    ] {
        let text = String::from_utf8_lossy(&w.send(get(&path).token(&tok)).await.body).into_owned();
        for id in [trailer, making, show_extra] {
            assert!(!text.contains(&id.to_string()), "{path}");
        }
    }

    // it plays through the normal stream route
    let file = ItemRepo::by_id(&w.repos, trailer).unwrap().unwrap().files[0].id;
    let r = w
        .send(get(&format!(
            "/Videos/{trailer}/stream?static=true&mediaSourceId={file}&ApiKey={tok}"
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE));
    let r = w
        .send(get(&format!("/Items/{trailer}?userId={uid}")).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["Type"], "Trailer");

    // a user without the library gets nothing, not even a hint that it exists
    let bob = w.login("bob").await;
    let priv_extra = {
        let secret = w.secret_movie;
        add_extra(
            &w,
            secret,
            ExtraType::Trailer,
            "Secret",
            "private/trailers",
            "x.mkv",
        )
    };
    let secret = w.secret_movie;
    assert_eq!(
        w.send(get(&format!("/Items/{secret}/LocalTrailers")).token(&bob))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(get(&format!("/Items/{priv_extra}")).token(&bob))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn age_limit_gives_extras_and_episodes_the_rating_of_their_parent() {
    let w = world();
    let r = &w.repos;
    r.set_official_rating(w.movie, Some("R")).unwrap();
    let trailer = add_extra(
        &w,
        w.movie,
        ExtraType::Trailer,
        "Movie",
        "movies/trailers",
        "t.mkv",
    );
    r.set_official_rating(w.series, Some("TV-14")).unwrap();
    r.set_official_rating(w.season1, None).unwrap();
    r.set_official_rating(w.ep1, None).unwrap();
    r.set_official_rating(w.ep2, None).unwrap();
    let pw = engine_auth::hash_password("secret-pass").unwrap();
    let kid = UserRepo::create(
        &w.repos,
        engine_domain::NewUser {
            name: "kid".into(),
            password_hash: Some(pw),
            policy: Policy {
                parental_rating: Some("TV-14".into()),
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap()
    .id;
    let tok = w.login("kid").await;
    let get_status = |p: String| {
        let w = &w;
        let tok = &tok;
        async move { w.send(get(&p).token(tok)).await.status }
    };
    // the series is TV-14: season and episodes without a rating of their own follow it
    for id in [w.series, w.season1, w.ep1, w.ep2] {
        assert_eq!(
            get_status(format!("/Items/{id}?userId={kid}")).await,
            StatusCode::OK
        );
    }
    let list = String::from_utf8_lossy(
        &w.send(
            get(&format!(
                "/Items?userId={kid}&Recursive=true&IncludeItemTypes=Episode"
            ))
            .token(&tok),
        )
        .await
        .body,
    )
    .into_owned();
    assert!(
        list.contains(&w.ep1.to_string()) && list.contains(&w.ep2.to_string()),
        "{list}"
    );
    // an R movie and its extras stay hidden
    assert_eq!(
        get_status(format!("/Items/{}?userId={kid}", w.movie)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_status(format!("/Items/{trailer}?userId={kid}")).await,
        StatusCode::NOT_FOUND
    );
    // a stricter series rating hides its episodes
    w.repos
        .set_official_rating(w.series, Some("TV-MA"))
        .unwrap();
    assert_eq!(
        get_status(format!("/Items/{}?userId={kid}", w.ep2)).await,
        StatusCode::NOT_FOUND
    );
    let list = String::from_utf8_lossy(
        &w.send(
            get(&format!(
                "/Items?userId={kid}&Recursive=true&IncludeItemTypes=Episode"
            ))
            .token(&tok),
        )
        .await
        .body,
    )
    .into_owned();
    assert!(!list.contains(&w.ep2.to_string()), "{list}");
}
