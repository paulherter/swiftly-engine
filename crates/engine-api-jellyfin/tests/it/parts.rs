//! A film in several files played by an app that knows parts: `AdditionalParts` hands out the
//! further files, and the place and the seen state count over the whole film.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::{DirRef, DirRepo, FileRepo, Id, ItemKind, ItemRepo};
use serde_json::{Value, json};

const MIN: i64 = 60_000;
const TICKS: i64 = 10_000;

struct Film {
    w: World,
    token: String,
    id: Id,
    /// The files in play order.
    files: Vec<Id>,
}

/// A film with parts of 60, 50 and 40 minutes.
async fn film() -> Film {
    let w = world();
    let dir_path = w.root.join("movies/Long Film (2020)");
    std::fs::create_dir_all(&dir_path).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: dir_path.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let files = [(3u32, 40 * MIN), (1, 60 * MIN), (2, 50 * MIN)]
        .into_iter()
        .map(|(no, ms)| {
            let name = format!("Long Film cd{no}.mkv");
            std::fs::write(dir_path.join(&name), bytes_of(MOVIE_SIZE)).unwrap();
            let mut f = file(&dir, &name, MOVIE_SIZE as u64);
            f.part_no = Some(no);
            f.media.as_mut().unwrap().duration_ms = Some(ms);
            f
        })
        .collect();
    let id = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_movies,
            ItemKind::Movie,
            "Long Film",
            "movie:long",
            None,
            None,
            files,
        )],
    )
    .unwrap()[0];
    let mut row = ItemRepo::by_id(&w.repos, id).unwrap().unwrap();
    row.files.sort_by_key(|f| f.part_no);
    let token = w.login("alice").await;
    Film {
        files: row.files.iter().map(|f| f.id).collect(),
        w,
        token,
        id,
    }
}

impl Film {
    async fn get(&self, uri: &str) -> Value {
        let r = self.w.send(get(uri).token(&self.token)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        r.json()
    }

    /// `POST /Sessions/Playing{what}` with a place in minutes.
    async fn play(&self, what: &str, id: Id, source: Option<Id>, session: &str, minutes: f64) {
        let mut body = json!({
            "ItemId": id.to_string(),
            "PlaySessionId": session,
            "PositionTicks": (minutes * MIN as f64) as i64 * TICKS,
        });
        if let Some(s) = source {
            body["MediaSourceId"] = s.to_string().into();
        }
        let r = self
            .w
            .send(
                get(&format!("/Sessions/Playing{what}"))
                    .method(Method::POST)
                    .token(&self.token)
                    .json(body),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    }

    async fn watch(&self, id: Id, source: Option<Id>, session: &str, minutes: f64) {
        self.play("", id, source, session, 0.0).await;
        self.play("/Progress", id, source, session, minutes).await;
        self.play("/Stopped", id, source, session, minutes).await;
    }

    async fn resume(&self) -> Vec<Value> {
        self.get("/UserItems/Resume").await["Items"]
            .as_array()
            .unwrap()
            .clone()
    }
}

fn percent(v: &Value) -> f64 {
    v["UserData"]["PlayedPercentage"].as_f64().unwrap()
}

#[tokio::test]
async fn additional_parts_are_the_further_files_and_play_by_their_id() {
    let f = film().await;
    for path in ["Items", "Videos"] {
        let v = f.get(&format!("/{path}/{}/AdditionalParts", f.id)).await;
        assert_eq!(v["TotalRecordCount"], 2, "{v}");
        assert_eq!(v["StartIndex"], 0);
        let ids: Vec<_> = v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, [f.files[1].to_string(), f.files[2].to_string()]);
        let second = &v["Items"][0];
        assert_eq!(second["Name"], "Long Film");
        assert_eq!(second["Type"], "Movie");
        assert_eq!(second["RunTimeTicks"], 50 * MIN * TICKS);
        let sources = second["MediaSources"].as_array().unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0]["Id"], f.files[1].to_string());
        assert_eq!(sources[0]["Name"], "Long Film cd2");
    }
    // The part is an item an app can open, plan and play.
    let part = f.get(&format!("/Items/{}", f.files[2])).await;
    assert_eq!(part["Id"], f.files[2].to_string());
    assert_eq!(part["RunTimeTicks"], 40 * MIN * TICKS);
    assert!(part.get("PartCount").is_none(), "{part}");
    let info =
        f.w.send(
            get(&format!("/Items/{}/PlaybackInfo", f.files[2]))
                .method(Method::POST)
                .token(&f.token)
                .json(json!({})),
        )
        .await
        .json();
    let sources = info["MediaSources"].as_array().unwrap();
    assert_eq!(sources.len(), 1, "{info}");
    assert_eq!(sources[0]["Name"], "Long Film cd3");
    let r =
        f.w.send(get(&format!("/Videos/{}/stream?static=true", f.files[2])).token(&f.token))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    // From a part on, only what comes after it.
    let v = f
        .get(&format!("/Items/{}/AdditionalParts", f.files[1]))
        .await;
    assert_eq!(v["TotalRecordCount"], 1);
    assert_eq!(v["Items"][0]["Id"], f.files[2].to_string());
}

#[tokio::test]
async fn the_end_of_the_first_part_is_no_seen_film_and_the_second_part_goes_on() {
    let f = film().await;
    f.watch(f.id, None, "s1", 60.0).await;
    let v = f.get(&format!("/Items/{}", f.id)).await;
    assert_eq!(v["UserData"]["Played"], false, "{}", v["UserData"]);
    assert_eq!(percent(&v).round(), 40.0);

    // The app opens the second part and stops at its 15th minute: minute 75 of the film.
    f.watch(f.files[1], None, "s2", 15.0).await;
    let v = f.get(&format!("/Items/{}", f.id)).await;
    assert_eq!(v["UserData"]["Played"], false);
    assert_eq!(percent(&v).round(), 50.0);
    // A player would seek there in the first file, which is only 60 minutes long.
    let inside = v["UserData"]["PlaybackPositionTicks"].as_i64().unwrap();
    assert!(inside < 60 * MIN * TICKS, "{inside}");

    // "Continue watching" goes on in the second file, at its 15th minute.
    let list = f.resume().await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["Id"], f.files[1].to_string());
    assert_eq!(list[0]["Name"], "Long Film");
    assert_eq!(
        list[0]["UserData"]["PlaybackPositionTicks"],
        15 * MIN * TICKS
    );
    assert_eq!(percent(&list[0]).round(), 50.0);
    // It still says that one more part follows.
    assert_eq!(list[0]["PartCount"], 2);

    // The last part to its end: the film is seen, once, and leaves the list.
    f.watch(f.files[2], None, "s3", 39.5).await;
    let v = f.get(&format!("/Items/{}", f.id)).await;
    assert_eq!(v["UserData"]["Played"], true);
    assert_eq!(v["UserData"]["PlayCount"], 1);
    assert_eq!(f.resume().await.len(), 0);
}

/// Apps that show the parts as sources keep the film's id and name the file.
#[tokio::test]
async fn a_report_that_names_the_file_counts_over_the_whole_film() {
    let f = film().await;
    f.watch(f.id, Some(f.files[2]), "s1", 10.0).await;
    let list = f.resume().await;
    assert_eq!(list[0]["Id"], f.files[2].to_string());
    assert_eq!(
        list[0]["UserData"]["PlaybackPositionTicks"],
        10 * MIN * TICKS
    );
    assert_eq!(percent(&list[0]).round(), 80.0);
}

/// The same from an app that still knows the film by the id of the server it moved from.
#[tokio::test]
async fn a_report_by_an_old_id_that_names_the_file_counts_over_the_whole_film() {
    let f = film().await;
    let old = Id::from_bytes([0x5a; 16]);
    f.w.repos
        .add_redirect(old, f.id, "jellyfin-import", 1)
        .unwrap();
    f.watch(old, Some(f.files[2]), "s1", 10.0).await;
    let list = f.resume().await;
    assert_eq!(list[0]["Id"], f.files[2].to_string());
    assert_eq!(percent(&list[0]).round(), 80.0);
}

#[tokio::test]
async fn a_place_in_the_first_part_resumes_the_film_itself() {
    let f = film().await;
    f.watch(f.id, None, "s1", 30.0).await;
    let list = f.resume().await;
    assert_eq!(list[0]["Id"], f.id.to_string());
    assert_eq!(list[0]["PartCount"], 3);
    assert_eq!(
        list[0]["UserData"]["PlaybackPositionTicks"],
        30 * MIN * TICKS
    );
    assert_eq!(percent(&list[0]).round(), 20.0);
}

#[tokio::test]
async fn marks_on_a_part_are_marks_on_the_film() {
    let f = film().await;
    let part = f.files[1];
    for (uri, method) in [
        (format!("/UserPlayedItems/{part}"), Method::POST),
        (format!("/UserFavoriteItems/{part}"), Method::POST),
    ] {
        let r =
            f.w.send(get(&uri).method(method).token(&f.token).json(json!({})))
                .await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
    }
    let v = f.get(&format!("/Items/{}", f.id)).await;
    assert_eq!(v["UserData"]["Played"], true);
    assert_eq!(v["UserData"]["IsFavorite"], true);
}

/// The id of a part opens no door: a hidden film's parts are 404, and only real parts count.
#[tokio::test]
async fn a_part_is_as_hidden_as_its_film() {
    let f = film().await;
    let bob = f.w.login("bob").await;
    let hidden = ItemRepo::by_id(&f.w.repos, f.w.secret_movie)
        .unwrap()
        .unwrap()
        .files[0]
        .id;
    for id in [f.w.secret_movie, hidden] {
        for uri in [
            format!("/Items/{id}"),
            format!("/Items/{id}/AdditionalParts"),
            format!("/Videos/{id}/AdditionalParts"),
        ] {
            let r = f.w.send(get(&uri).token(&bob)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        }
    }
    // The file of an ordinary film is no item.
    let plain = ItemRepo::by_id(&f.w.repos, f.w.movie)
        .unwrap()
        .unwrap()
        .files[0]
        .id;
    assert!(FileRepo::get(&f.w.repos, plain).unwrap().is_some());
    let r =
        f.w.send(get(&format!("/Items/{plain}")).token(&f.token))
            .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
