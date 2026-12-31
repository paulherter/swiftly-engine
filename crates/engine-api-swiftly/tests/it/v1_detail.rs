//! v1 detail (`genres`, `studios`, `streams`) and `GET /items/latest` equal what the engine's own Jellyfin routes
//! answer for the same items.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use engine_domain::*;
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

/// Genres and studios for every item.
struct FakeMeta;

impl MetaRepo for FakeMeta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, _: Id, kind: &str) -> Result<Vec<String>> {
        Ok(match kind {
            "genre" => vec![
                "Drama".into(),
                "Sci-Fi".into(),
                "science fiction".into(),
                "Sci-Fi & Fantasy".into(),
                "drama".into(),
            ],
            "studio" => vec!["Acme Pictures".into(), "Second Unit".into()],
            _ => vec![],
        })
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
}

/// The Jellyfin adapter on the same core, asked with the same token.
async fn jf(w: &World, token: &str, uri: &str) -> Value {
    let app = engine_api_jellyfin::router(w.core.clone());
    let req = Request::builder()
        .uri(uri)
        .header("x-emby-token", token)
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    let body = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i["Id"].as_str().or(i["id"].as_str()).unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn detail_genres_studios_and_streams_equal_the_jellyfin_route() {
    let w = world_meta(Arc::new(FakeMeta));
    let t = w.login("alice").await;
    let v1 = w.send(get(&format!("/items/{}", w.movie)).token(&t)).await;
    assert_eq!(v1.status, StatusCode::OK);
    let v1 = v1.json();
    let alice = w.alice;
    let jf = jf(&w, &t, &format!("/Users/{alice}/Items/{}", w.movie)).await;

    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|g| g.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&v1["genres"]), names(&jf["Genres"]));
    assert_eq!(
        names(&v1["genres"]),
        ["Drama", "Science Fiction", "Fantasy"]
    );

    let studios: Vec<(String, String)> = v1["studios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap().into(),
                s["name"].as_str().unwrap().into(),
            )
        })
        .collect();
    let jf_studios: Vec<(String, String)> = jf["Studios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["Id"].as_str().unwrap().into(),
                s["Name"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(studios.len(), 2);
    assert_eq!(studios, jf_studios);

    let files = v1["files"].as_array().unwrap();
    let sources = jf["MediaSources"].as_array().unwrap();
    assert_eq!(files.len(), sources.len());
    assert!(!files.is_empty());
    for (i, (f, src)) in files.iter().zip(sources).enumerate() {
        // Jellyfin names the first source after the item (JellyCon streams by it); the v1 API keeps file ids.
        if i == 0 {
            assert_eq!(src["Id"], v1["id"]);
        } else {
            assert_eq!(f["id"], src["Id"]);
        }
        assert_eq!(f["bitrate"], src["Bitrate"]);
        let streams = f["streams"].as_array().unwrap();
        let jstreams = src["MediaStreams"].as_array().unwrap();
        assert_eq!(streams.len(), 3, "video, audio, subtitle");
        assert_eq!(streams.len(), jstreams.len());
        for (s, j) in streams.iter().zip(jstreams) {
            assert_eq!(s["index"], j["Index"]);
            assert_eq!(
                s["kind"].as_str().unwrap(),
                j["Type"].as_str().unwrap().to_lowercase()
            );
            for (a, b) in [
                ("codec", "Codec"),
                ("language", "Language"),
                ("title", "Title"),
                ("displayTitle", "DisplayTitle"),
                ("isDefault", "IsDefault"),
                ("isForced", "IsForced"),
                ("isExternal", "IsExternal"),
                ("isHearingImpaired", "IsHearingImpaired"),
                ("isText", "IsTextSubtitleStream"),
                ("width", "Width"),
                ("height", "Height"),
                ("bitrate", "BitRate"),
                ("channels", "Channels"),
                ("channelLayout", "ChannelLayout"),
                ("sampleRate", "SampleRate"),
                ("profile", "Profile"),
                ("hdrType", "VideoRangeType"),
                ("colorTransfer", "ColorTransfer"),
                ("colorPrimaries", "ColorPrimaries"),
            ] {
                assert_eq!(s[a], j[b], "stream {} field {a}", s["index"]);
            }
        }
        assert_eq!(streams[0]["kind"], "video");
        assert_eq!(streams[0]["height"], 1080);
        assert_eq!(streams[0]["hdrType"], "SDR");
        assert_eq!(streams[1]["channelLayout"], "5.1");
        assert_eq!(streams[2]["isText"], true);
    }
}

/// The header fields the Player reads from the Jellyfin detail: the same values in v1.
#[tokio::test]
async fn detail_header_fields_equal_the_jellyfin_route() {
    let w = world_meta(Arc::new(FakeMeta));
    let t = w.login("alice").await;
    let alice = w.alice;
    for id in [w.movie, w.series, w.season1, w.ep1] {
        let v1 = w.send(get(&format!("/items/{id}")).token(&t)).await.json();
        let jf = jf(&w, &t, &format!("/Users/{alice}/Items/{id}")).await;
        assert_eq!(
            v1["premiereAt"].is_null(),
            jf["PremiereDate"].is_null(),
            "{id} premiere"
        );
        let providers = |v: &Value| v.as_object().cloned().unwrap_or_default();
        assert_eq!(
            providers(&v1["providerIds"]),
            providers(&jf["ProviderIds"]),
            "{id} providers"
        );
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        assert_eq!(
            list(&v1["taglines"]),
            list(&jf["Taglines"]),
            "{id} taglines"
        );
        for (a, b) in [
            ("childCount", "ChildCount"),
            ("recursiveItemCount", "RecursiveItemCount"),
            ("localTrailerCount", "LocalTrailerCount"),
            ("locationType", "LocationType"),
        ] {
            assert_eq!(v1[a], jf[b], "{id} field {a}");
        }
        assert_eq!(
            v1["userData"]["unplayedCount"], jf["UserData"]["UnplayedItemCount"],
            "{id} unplayed"
        );
    }
    let series = w
        .send(get(&format!("/items/{}", w.series)).token(&t))
        .await
        .json();
    assert!(series["recursiveItemCount"].as_u64().unwrap() > 0);
    assert!(
        series["userData"]["unplayedCount"].as_u64().unwrap() > 0,
        "none played yet"
    );
    assert_eq!(series["locationType"], "FileSystem");
}

#[tokio::test]
async fn lists_stay_without_detail_fields() {
    let w = world_meta(Arc::new(FakeMeta));
    let t = w.login("alice").await;
    let l = w
        .send(get("/items?kind=movie&recursive=true").token(&t))
        .await
        .json();
    let first = &l["items"][0];
    assert!(first.get("genres").is_none());
    assert!(first.get("studios").is_none());
    assert!(first["files"][0].get("streams").is_none());
    assert!(first.get("providerIds").is_none());
    assert!(first.get("locationType").is_none());
}

#[tokio::test]
async fn latest_equals_the_jellyfin_route_in_order() {
    let w = world();
    let t = w.login("alice").await;
    // Newest additions come last in time, so they lead the list.
    for (n, title) in ["Old Film", "Mid Film", "New Film"].iter().enumerate() {
        w.repos.set_now(5_000_000_000_000 + n as i64 * 1_000_000);
        let dir = DirRef {
            library: w.lib_movies,
            abs_path: w.root.join("movies"),
        };
        let mut up = item(
            w.lib_movies,
            ItemKind::Movie,
            title,
            &format!("movie:latest:{title}"),
            None,
            None,
            vec![file(&dir, &format!("{title}.mkv"), 10)],
        );
        // One title per TMDB id: lists show a title once.
        up.provider_ids = vec![(Provider::Tmdb, format!("77{n}"))];
        ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap();
    }
    let alice = w.alice;
    for (v1q, jfq) in [
        ("limit=20&groupItems=true", "Limit=20&GroupItems=true"),
        ("limit=20&groupItems=false", "Limit=20&GroupItems=false"),
        ("limit=2", "Limit=2"),
        (
            &format!("limit=20&libraryId={}", w.lib_movies),
            &format!("Limit=20&ParentId={}", w.lib_movies),
        ),
        (
            &format!("limit=20&groupItems=false&libraryId={}", w.lib_shows),
            &format!("Limit=20&GroupItems=false&ParentId={}", w.lib_shows),
        ),
        (
            &format!("limit=20&libraryId={}", w.lib_shows),
            &format!("Limit=20&ParentId={}", w.lib_shows),
        ),
    ] {
        let r = w.send(get(&format!("/items/latest?{v1q}")).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{v1q}: {:?}", r.json());
        let mine = ids(&r.json()["items"]);
        let theirs = ids(&jf(&w, &t, &format!("/Users/{alice}/Items/Latest?{jfq}")).await);
        assert_eq!(mine, theirs, "{v1q}");
        assert!(!mine.is_empty());
    }
    // New files lead; the series shows once when grouped, its episodes alone when not.
    let r = w.send(get("/items/latest?limit=20").token(&t)).await.json();
    let titles: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(&titles[..3], ["New Film", "Mid Film", "Old Film"]);
    assert_eq!(titles.iter().filter(|t| **t == "Show").count(), 1);
    let r = w
        .send(get("/items/latest?limit=20&groupItems=false").token(&t))
        .await
        .json();
    let kinds: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "episode").count(), 2);
}

#[tokio::test]
async fn latest_needs_a_token_and_hides_private_libraries() {
    let w = world();
    let r = w.send(get("/items/latest")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let t = w.login("bob").await;
    let r = w
        .send(get(&format!("/items/latest?libraryId={}", w.lib_private)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        !ids(&r.json()["items"]).contains(&w.secret_movie.to_string()),
        "bob must not see the secret movie"
    );
    let all = w.send(get("/items/latest?limit=50").token(&t)).await.json();
    assert!(!ids(&all["items"]).contains(&w.secret_movie.to_string()));
}

#[tokio::test]
async fn genre_variants_merge_in_the_genre_list() {
    let w = world_meta(Arc::new(FakeMeta));
    let t = w.login("alice").await;
    let alice = w.alice;
    let g = jf(&w, &t, &format!("/Genres?userId={alice}")).await;
    let mut got = ids_names(&g["Items"]);
    got.sort();
    assert_eq!(got, ["Drama", "Fantasy", "Science Fiction"]);
}

fn ids_names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

/// The score and the age rating stand in every row and on every page, here and in the Jellyfin routes.
#[tokio::test]
async fn rating_and_age_rating_come_with_every_title() {
    let w = world();
    let t = w.login("alice").await;
    let all = [
        (w.movie, "FSK 16", 7.8),
        (w.series, "FSK 12", 8.4),
        (w.season1, "FSK 12", 6.1),
        (w.ep1, "FSK 6", 9.1),
    ];
    for (id, age, score) in all {
        w.repos
            .edit_item(id, |i| {
                (i.official_rating, i.community_rating) = (Some(age.into()), Some(score));
            })
            .unwrap();
    }
    let v1 = |uri: String| {
        let (w, t) = (&w, &t);
        async move {
            let r = w.send(get(&uri).token(t)).await;
            assert_eq!(r.status, StatusCode::OK, "{uri}");
            r.json()
        }
    };
    let row = |v: &Value, id: Id| {
        let list = v.as_array().unwrap().iter();
        list.clone()
            .find(|i| i["id"] == id.to_string() || i["Id"] == id.to_string())
            .unwrap_or_else(|| panic!("{id} is missing in {v}"))
            .clone()
    };
    let shows = |v: &Value, age: &str, score: f64, what: &str| {
        let of = |a: &str, b: &str| v.get(a).or_else(|| v.get(b)).cloned().unwrap_or_default();
        assert_eq!(of("officialRating", "OfficialRating"), age, "{what}");
        let got = of("communityRating", "CommunityRating").as_f64();
        assert!(
            got.is_some_and(|g| (g - score).abs() < 0.01),
            "{what}: {got:?}"
        );
    };
    let latest = v1("/items/latest?limit=50".into()).await;
    let jf_all = format!("/Users/{}/Items?Recursive=true&Limit=100", w.alice);
    let jf_all = jf(&w, &t, &jf_all).await;
    // What Swiftly Player asks for its start page: every row in one call, an episode with its series.
    let ids: Vec<String> = all.iter().map(|a| a.0.to_string()).collect();
    let ids = ids.join(",");
    let asked = jf(&w, &t, &format!("/Users/{}/Items?Ids={ids}", w.alice)).await;
    let episode = row(&asked["Items"], w.ep1);
    assert_eq!(episode["SeriesId"], w.series.to_string());
    for (id, age, score) in all {
        shows(&v1(format!("/items/{id}")).await, age, score, "v1 page");
        let page = jf(&w, &t, &format!("/Users/{}/Items/{id}", w.alice)).await;
        shows(&page, age, score, "Jellyfin page");
        shows(&row(&jf_all["Items"], id), age, score, "Jellyfin list");
        shows(&row(&asked["Items"], id), age, score, "Jellyfin by ids");
    }
    for (id, age, score) in &all[..2] {
        shows(&row(&latest["items"], *id), age, *score, "v1 latest");
    }
}
