//! A film in several files on v1: a plan without a file starts in the part that holds the place,
//! the report counts over the whole film, and what was found in the first file stays there.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{World, bytes_of, file, get, item, world};
use engine_domain::{
    DirRef, DirRepo, Id, ItemKind, ItemRepo, MediaSegment, SegmentKind, SegmentRepo, SegmentSource,
};
use serde_json::{Value, json};

const MIN: i64 = 60_000;

/// A film with parts of 60 and 40 minutes; its files in play order.
fn film(w: &World) -> (Id, Vec<Id>) {
    let dir_path = w.root.join("movies/Long Film (2020)");
    std::fs::create_dir_all(&dir_path).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: dir_path.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let files = [(2u32, 40 * MIN), (1, 60 * MIN)]
        .into_iter()
        .map(|(no, ms)| {
            let name = format!("Long Film cd{no}.mkv");
            std::fs::write(dir_path.join(&name), bytes_of(1000)).unwrap();
            let mut f = file(&dir, &name, 1000);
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
    (id, row.files.iter().map(|f| f.id).collect())
}

async fn plan(w: &World, token: &str, item: Id, more: Value) -> Value {
    let mut body = json!({
        "itemId": item.to_string(),
        "capabilities": {
            "containers": ["matroska", "mp4"],
            "videoCodecs": ["h264", "hevc"],
            "audioCodecs": ["aac", "eac3"],
            "subtitles": ["subrip"],
            "maxHeight": 2160,
            "hdr": true,
            "dv": false
        }
    });
    for (k, v) in more.as_object().unwrap() {
        body[k] = v.clone();
    }
    let r = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(token)
                .json(body),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()
}

#[tokio::test]
async fn a_plan_without_a_file_starts_in_the_part_that_holds_the_place() {
    let w = world();
    let (id, files) = film(&w);
    let t = w.login("alice").await;
    // (asked place in minutes, the part, the place inside it)
    for (at, part, inside) in [(0, 0, 0), (30, 0, 30), (60, 1, 0), (75, 1, 15)] {
        let p = plan(&w, &t, id, json!({"startMs": at * MIN})).await;
        assert_eq!(p["fileId"], files[part].to_string(), "minute {at}");
        assert_eq!(p["startMs"], inside * MIN, "minute {at}");
        assert_eq!(p["parts"][1]["offsetMs"], 60 * MIN);
    }
    // A named file: the place is the one inside that file.
    let p = plan(
        &w,
        &t,
        id,
        json!({"fileId": files[1].to_string(), "startMs": 5 * MIN}),
    )
    .await;
    assert_eq!(p["fileId"], files[1].to_string());
    assert_eq!(p["startMs"], 5 * MIN);

    // The report counts over the film: minute 75 of 100 is a place, minute 95 is seen.
    let session = p["playSessionId"].as_str().unwrap();
    for (minute, played, place) in [(75, false, 75 * MIN), (95, true, 0)] {
        let r = w
            .send(
                get(&format!("/playback/{session}/progress"))
                    .method(Method::POST)
                    .token(&t)
                    .json(json!({"positionMs": minute * MIN, "paused": false})),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let v = w.send(get(&format!("/items/{id}")).token(&t)).await.json();
        assert_eq!(v["userData"]["played"], played, "minute {minute}");
        assert_eq!(v["userData"]["positionMs"], place, "minute {minute}");
    }
}

#[tokio::test]
async fn segments_belong_to_the_first_part_and_its_end_is_not_the_credits() {
    let w = world();
    let (id, files) = film(&w);
    let seg = |n: u8, kind, start_ms, end_ms| MediaSegment {
        id: Id::from_bytes([n; 16]),
        item_id: id,
        kind,
        start_ms,
        end_ms,
        source: SegmentSource::Manual,
        confidence: 100,
    };
    w.segments
        .replace(
            id,
            SegmentSource::Manual,
            1,
            vec![
                seg(7, SegmentKind::Intro, 0, MIN),
                seg(8, SegmentKind::Outro, 58 * MIN, 60 * MIN),
            ],
        )
        .unwrap();
    let t = w.login("alice").await;
    let first = plan(&w, &t, id, json!({})).await;
    assert_eq!(
        first["segments"],
        json!([{"kind": "intro", "startMs": 0, "endMs": MIN}])
    );
    let second = plan(&w, &t, id, json!({"fileId": files[1].to_string()})).await;
    assert_eq!(second["segments"], json!([]));
}
