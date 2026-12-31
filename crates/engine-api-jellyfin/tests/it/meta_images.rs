//! M3: resized images with cache headers, genres/studios/people on items, identify (administrators only).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use std::sync::Arc;

use axum::http::{Method, StatusCode, header};
use common::*;
use engine_domain::*;
use serde_json::json;

struct FakeMeta;

impl MetaRepo for FakeMeta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, _: Id, kind: &str) -> Result<Vec<String>> {
        Ok(match kind {
            "genre" => vec!["Drama".into(), "Crime".into()],
            "studio" => vec!["Studio One".into()],
            _ => vec![],
        })
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![PersonView {
            person_id: Id::from_bytes([9; 16]),
            name: "Act One".into(),
            kind: "actor".into(),
            role: Some("Hero".into()),
            tmdb_id: Some(1),
        }])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
}

struct FakeIdentifier(std::sync::Mutex<Vec<(Id, String)>>);

impl Identifier for FakeIdentifier {
    fn search(&self, kind: &str, name: &str, year: Option<i32>) -> Result<Vec<RemoteHit>> {
        assert_eq!(kind, "movie");
        Ok(vec![RemoteHit {
            provider: Provider::Tmdb,
            external_id: "603".into(),
            title: name.to_owned(),
            year,
            overview: None,
            kind: None,
        }])
    }
    fn identify(&self, item: Id, _: Provider, ext: &str) -> Result<()> {
        self.0.lock().unwrap().push((item, ext.to_owned()));
        Ok(())
    }
}

fn anon(uri: &str) -> Req<'static> {
    Req {
        headers: vec![],
        ..get(uri)
    }
}

fn real_poster(w: &World) {
    let img = image::RgbImage::from_fn(400, 600, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 7])
    });
    img.save(w.root.join("movies").join("poster.jpg")).unwrap(); // PNG bytes under a .jpg name: the content decides
}

#[tokio::test]
async fn images_are_resized_with_cache_headers() {
    let cache = tempfile::tempdir().unwrap();
    let svc = engine_images::ImageService::new(cache.path(), 2);
    let w = world_with(|c| c.with_image_service(svc));
    real_poster(&w);
    let uri = format!(
        "/Items/{}/Images/Primary?maxHeight=150&quality=70&tag=abc",
        w.movie
    );
    let r = w.send(anon(&uri)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(
        r.headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    let img = image::load_from_memory(&r.body).unwrap();
    assert_eq!((img.width(), img.height()), (100, 150));
    // ETag round trip
    let etag = r.headers[header::ETAG].to_str().unwrap().to_owned();
    let r2 = w
        .send(Req {
            headers: vec![("If-None-Match", etag)],
            ..anon(&uri)
        })
        .await;
    assert_eq!((r2.status, r2.body.len()), (StatusCode::NOT_MODIFIED, 0));
    // webp when the client accepts it (and libwebp is built in)
    let r3 = w
        .send(Req {
            headers: vec![("Accept", "image/webp,*/*".into())],
            ..anon(&uri)
        })
        .await;
    let ct = r3.headers[header::CONTENT_TYPE].to_str().unwrap();
    assert!(ct == "image/webp" || ct == "image/jpeg", "{ct}"); // webp needs libwebp in the build
    // without `tag` the cache is short; without size params the original is served as stored
    let r4 = w
        .send(anon(&format!(
            "/Items/{}/Images/Primary?maxHeight=150",
            w.movie
        )))
        .await;
    assert_eq!(r4.headers[header::CACHE_CONTROL], "public, max-age=86400");
    let r5 = w
        .send(anon(&format!("/Items/{}/Images/Primary", w.movie)))
        .await;
    assert_eq!(image::load_from_memory(&r5.body).unwrap().width(), 400);
}

/// The disk with the original sleeps or is away: every tile that was made once still comes, from
/// the lists down to the picture, and also after a restart.
#[tokio::test]
async fn a_finished_tile_does_not_need_the_original() {
    let cache = tempfile::tempdir().unwrap();
    let svc = || engine_images::ImageService::new(cache.path(), 2);
    let w = world_with(|c| c.with_image_service(svc()));
    real_poster(&w);
    let original = w.root.join("movies").join("poster.jpg");
    let away = w.root.join("movies").join("poster.away");
    let ask = |query: &str, accept: Option<&str>| {
        let uri = format!("/Items/{}/Images/Primary?{query}", w.movie);
        let headers = accept.map(|a| ("Accept", a.to_owned()));
        (uri, headers)
    };
    let tiles = [
        ask("maxWidth=100", None),
        ask("maxWidth=100", Some("image/webp,*/*")),
        ask("fillHeight=90&quality=50", None),
        ask("maxWidth=5000", None),
        ask("maxWidth=80&format=Jpg", None),
    ];
    let t = w.login("alice").await;
    let list = format!("/Items?Ids={}", w.movie);
    let tag = |r: &Resp| r.json()["Items"][0]["ImageTags"]["Primary"].clone();
    let mut first = Vec::new();
    for (uri, headers) in &tiles {
        let r = w
            .send(Req {
                headers: headers.clone().into_iter().collect(),
                ..anon(uri)
            })
            .await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        first.push((r.headers[header::ETAG].clone(), r.body));
    }
    let known = tag(&w.send(get(&list).token(&t)).await);
    assert!(known.is_string());

    std::fs::rename(&original, &away).unwrap();
    for (n, (uri, headers)) in tiles.iter().enumerate() {
        let r = w
            .send(Req {
                headers: headers.clone().into_iter().collect(),
                ..anon(uri)
            })
            .await;
        assert_eq!(r.status, StatusCode::OK, "{uri} without its original");
        assert_eq!(
            (&r.headers[header::ETAG], &r.body),
            (&first[n].0, &first[n].1)
        );
    }
    let r = w.send(get(&list).token(&t)).await;
    assert_eq!(tag(&r), known, "the list still names the picture");
    // A size nobody asked for before needs the original.
    let r = w.send(anon(&ask("maxWidth=33", None).0)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// A disc on nothing, as PNG or WebP: its corners must stay see-through at every size.
fn real_logo(w: &World, format: image::ImageFormat) {
    let img = image::RgbaImage::from_fn(400, 300, |x, y| {
        let (dx, dy) = (i64::from(x) - 200, i64::from(y) - 150);
        let a = if dx * dx + dy * dy < 10_000 { 255 } else { 0 };
        image::Rgba([if a == 0 { 0 } else { 200 }, 0, 0, a])
    });
    let to = w.root.join("movies").join("poster.jpg"); // the content decides, not the name
    img.save_with_format(to, format).unwrap();
}

#[tokio::test]
async fn see_through_pictures_stay_see_through_when_resized() {
    for source in [image::ImageFormat::Png, image::ImageFormat::WebP] {
        let cache = tempfile::tempdir().unwrap();
        let svc = engine_images::ImageService::new(cache.path(), 2);
        let w = world_with(|c| c.with_image_service(svc));
        real_logo(&w, source);
        for (query, accept, kind) in [
            ("maxWidth=300", None, "image/png"),
            ("maxWidth=40", None, "image/png"),
            ("maxWidth=4000", Some("image/*"), "image/png"),
            ("maxWidth=300&format=Png", Some("image/webp"), "image/png"),
            ("maxWidth=300&format=Webp", None, "image/webp"),
            ("maxWidth=300", Some("image/webp,*/*"), "image/webp"),
        ] {
            let uri = format!("/Items/{}/Images/Primary?{query}", w.movie);
            let mut req = anon(&uri);
            if let Some(a) = accept {
                req.headers = vec![("Accept", a.into())];
            }
            let r = w.send(req).await;
            let got = r.headers[header::CONTENT_TYPE].to_str().unwrap();
            // The builds without libwebp write PNG in its place.
            assert!(
                got == kind || (kind == "image/webp" && got == "image/png"),
                "{source:?} {query} {accept:?}: {got}"
            );
            let img = image::load_from_memory(&r.body).unwrap().to_rgba8();
            let (iw, ih) = img.dimensions();
            assert_eq!(img.get_pixel(0, 0).0[3], 0, "{source:?} {query}: corner");
            assert_eq!(img.get_pixel(iw / 2, ih / 2).0[3], 255, "{query}: middle");
        }
        // JPEG only for the one who names it.
        let uri = format!("/Items/{}/Images/Primary?maxWidth=300&format=Jpg", w.movie);
        let r = w.send(anon(&uri)).await;
        assert_eq!(r.headers[header::CONTENT_TYPE], "image/jpeg");
    }
}

#[tokio::test]
async fn undecodable_image_falls_back_to_the_stored_file() {
    let cache = tempfile::tempdir().unwrap();
    let svc = engine_images::ImageService::new(cache.path(), 1);
    let w = world_with(|c| c.with_image_service(svc));
    // the fixture poster is four bytes, not an image
    let r = w
        .send(anon(&format!(
            "/Items/{}/Images/Primary?maxHeight=50",
            w.movie
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body.len(), 4);
}

#[tokio::test]
async fn items_carry_genres_studios_and_people() {
    let w = world_with(|c| c.with_meta(Arc::new(FakeMeta)));
    let tok = w.login("alice").await;
    let r = w
        .send(get(&format!("/Items/{}", w.movie)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["Genres"], json!(["Drama", "Crime"]));
    assert_eq!(j["Studios"][0]["Name"], "Studio One");
    assert_eq!(j["People"][0]["Name"], "Act One");
    assert_eq!(j["People"][0]["Type"], "Actor");
    assert_eq!(j["People"][0]["Role"], "Hero");
}

#[tokio::test]
async fn identify_is_for_administrators() {
    let ident = Arc::new(FakeIdentifier(Default::default()));
    let i2 = Arc::clone(&ident);
    let w = world_with(move |c| c.with_identifier(i2));
    let body = json!({"SearchInfo": {"Name": "The Matrix", "Year": 1999}});
    let bob = w.login("bob").await;
    let r = w
        .send(
            get("/Items/RemoteSearch/Movie")
                .method(Method::POST)
                .token(&bob)
                .json(body.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let tok = w.login("alice").await;
    let r = w
        .send(
            get("/Items/RemoteSearch/Movie")
                .method(Method::POST)
                .token(&tok)
                .json(body),
        )
        .await;
    let (status, j) = (r.status, r.json());
    assert_eq!(status, StatusCode::OK, "{j}");
    {
        assert_eq!(j[0]["ProviderIds"]["Tmdb"], "603");
        let uri = format!("/Items/RemoteSearch/Apply/{}", w.movie);
        let r = w
            .send(
                get(&uri)
                    .method(Method::POST)
                    .token(&tok)
                    .json(json!({"ProviderIds": {"Tmdb": "603"}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(ident.0.lock().unwrap()[0].1, "603");
        let r = w
            .send(
                get(&uri)
                    .method(Method::POST)
                    .token(&tok)
                    .json(json!({"ProviderIds": {"Tmdb": "x/../y"}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn resize_params_are_validated_and_clamped() {
    let cache = tempfile::tempdir().unwrap();
    let w = world_with(|c| c.with_image_service(engine_images::ImageService::new(cache.path(), 2)));
    real_poster(&w);
    let base = format!("/Items/{}/Images/Primary", w.movie);
    for bad in [
        "width=-1",
        "maxWidth=abc",
        "maxHeight=1.5",
        "quality=-3",
        "quality=x",
        "maxWidth=99999999999999999999",
    ] {
        let r = w.send(anon(&format!("{base}?{bad}"))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let a = w.send(anon(&format!("{base}?maxWidth=5000"))).await;
    let b = w.send(anon(&format!("{base}?maxWidth=99999"))).await;
    let q0 = w
        .send(anon(&format!("{base}?maxHeight=100&quality=0")))
        .await;
    assert_eq!(
        (a.status, b.status, q0.status),
        (StatusCode::OK, StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(a.headers[header::ETAG], b.headers[header::ETAG]); // same cache file
}

#[tokio::test]
async fn oversized_or_foreign_images_are_not_served() {
    let cache = tempfile::tempdir().unwrap();
    let w = world_with(|c| c.with_image_service(engine_images::ImageService::new(cache.path(), 2)));
    let poster = w.root.join("movies").join("poster.jpg");
    // 100 MP header: refused with and without resize
    let mut ihdr = b"IHDR".to_vec();
    ihdr.extend_from_slice(&10_000u32.to_be_bytes());
    ihdr.extend_from_slice(&10_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let crc = |d: &[u8]| {
        let mut c = 0xFFFF_FFFFu32;
        for &b in d {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    };
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    png.extend_from_slice(&ihdr);
    png.extend_from_slice(&crc(&ihdr).to_be_bytes());
    png.extend_from_slice(&[0, 0, 0, 0]);
    png.extend_from_slice(b"IDAT");
    png.extend_from_slice(&crc(b"IDAT").to_be_bytes());
    std::fs::write(&poster, &png).unwrap();
    let base = format!("/Items/{}/Images/Primary", w.movie);
    for q in ["?maxHeight=100", ""] {
        let r = w.send(anon(&format!("{base}{q}"))).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{q:?}");
    }
    // an SVG under a .jpg name
    std::fs::write(&poster, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    for q in ["?maxHeight=100", ""] {
        let r = w.send(anon(&format!("{base}{q}"))).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{q:?}");
    }
}

#[tokio::test]
async fn genres_route_lists_each_genre_once_like_jellyfin() {
    let w = world_with(|c| c.with_meta(Arc::new(FakeMeta)));
    let tok = w.login("alice").await;
    let r = w
        .send(
            get("/Genres?SortBy=SortName&SortOrder=Ascending&IncludeItemTypes=Movie,Series&Recursive=true")
                .token(&tok),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let names: Vec<&str> = j["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Crime", "Drama"]); // both items carry both genres: listed once, A to Z
    assert_eq!(j["TotalRecordCount"], 2);
    assert_eq!(j["Items"][0]["Type"], "Genre");
    assert_eq!(j["Items"][0]["Id"].as_str().unwrap().len(), 32);
    // a stable id, and the search term and descending order work
    let again = w
        .send(get("/Genres?SortOrder=Descending&SearchTerm=dr").token(&tok))
        .await
        .json();
    assert_eq!(again["Items"].as_array().unwrap().len(), 1);
    assert_eq!(again["Items"][0]["Id"], j["Items"][1]["Id"]);
    // ParentId of a library narrows it (the shows library has the same fake genres)
    let r = w
        .send(get(&format!("/Genres?ParentId={}", w.lib_shows)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // without a token: 401, like every other route
    assert_eq!(
        w.send(anon("/Genres")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_tag_is_only_advertised_for_a_picture_that_exists() {
    // A row can outlive its file (emptied cache, database copied to another box). The item must
    // then name no Primary tag, and with the file there the tag answers 200.
    let w = world();
    let tok = w.login("alice").await;
    let uri = format!("/Items/{}", w.movie);
    std::fs::remove_file(w.root.join("movies").join("poster.jpg")).unwrap();
    let gone = w.send(get(&uri).token(&tok)).await.json();
    assert!(gone["ImageTags"].get("Primary").is_none(), "{gone}");
    real_poster(&w);
    let there = w.send(get(&uri).token(&tok)).await.json();
    assert_eq!(there["ImageTags"]["Primary"], "tag123");
    let r = w
        .send(get(&format!("/Items/{}/Images/Primary?tag=tag123", w.movie)).token(&tok))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}
