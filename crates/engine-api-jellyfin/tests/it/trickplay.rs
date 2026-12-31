//! Trickplay and media segment routes: sign-in needed (SEC-60), hidden items are 404 (SEC-51),
//! only integers in the path, only generated sets answer.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::*;
use engine_domain::{Id, ItemRepo, MediaSegment, SegmentKind, SegmentRepo, SegmentSource};
use engine_ffmpeg::trickplay::{self, Info};
use engine_testkit::FakeSegments;

struct T {
    w: World,
    segs: Arc<FakeSegments>,
    cache: tempfile::TempDir,
}

fn setup() -> T {
    let cache = tempfile::tempdir().unwrap();
    let segs = Arc::new(FakeSegments::default());
    let (c, s) = (cache.path().to_owned(), Arc::clone(&segs));
    let w = world_with(move |core| core.with_trickplay_cache(c).with_segments(s));
    T { w, segs, cache }
}

fn file_of(w: &World, item: Id) -> Id {
    ItemRepo::by_id(&w.repos, item).unwrap().unwrap().files[0].id
}

/// Writes a finished 130-thumbnail set (2 sheets) for the item's file.
fn make_set(t: &T, item: Id, width: u32) {
    let f = file_of(&t.w, item);
    let dir = trickplay::set_dir(t.cache.path(), &f.to_string(), width);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..2 {
        std::fs::write(dir.join(format!("{i}.jpg")), [0xFF, 0xD8, 0xFF, i as u8]).unwrap();
    }
    let info = Info {
        width,
        height: 180,
        tile_width: 10,
        tile_height: 10,
        thumbnail_count: 130,
        interval_ms: 10_000,
        bandwidth: 4242,
        size: 1,
        mtime_ns: 1,
    };
    std::fs::write(dir.join("info.json"), serde_json::to_vec(&info).unwrap()).unwrap();
}

#[tokio::test]
async fn trickplay_routes_need_a_token() {
    let t = setup();
    make_set(&t, t.w.movie, 320);
    let id = t.w.movie;
    for p in [
        format!("/Videos/{id}/Trickplay/320/tiles.m3u8"),
        format!("/Videos/{id}/Trickplay/320/0.jpg"),
        format!("/MediaSegments/{id}"),
    ] {
        assert_eq!(
            t.w.send(get(&p)).await.status,
            StatusCode::UNAUTHORIZED,
            "{p}"
        );
    }
}

#[tokio::test]
async fn a_visible_set_is_served_as_playlist_and_sheets() {
    let t = setup();
    make_set(&t, t.w.movie, 320);
    let (id, tok) = (t.w.movie, t.w.login("alice").await);
    let r =
        t.w.send(get(&format!("/Videos/{id}/Trickplay/320/tiles.m3u8")).token(&tok))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    let body = String::from_utf8(r.body).unwrap();
    assert!(body.contains("#EXT-X-IMAGES-ONLY"));
    assert!(body.contains("#EXT-X-TILES:RESOLUTION=320x180,LAYOUT=10x10,DURATION=10.000"));
    assert!(
        body.contains("\n1.jpg\n") && !body.contains("api_key"),
        "a header client does not get its token written into URLs: {body}"
    );
    // a client that asked with api_key gets it back, because its player cannot send headers
    let r =
        t.w.send(get(&format!(
            "/Videos/{id}/Trickplay/320/tiles.m3u8?api_key={tok}"
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let body = String::from_utf8(r.body).unwrap();
    assert!(
        body.contains(&format!("\n1.jpg?api_key={tok}\n")),
        "sheet URLs carry the token: {body}"
    );
    let r =
        t.w.send(get(&format!("/Videos/{id}/Trickplay/320/1.jpg")).token(&tok))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert_eq!(r.body, vec![0xFF, 0xD8, 0xFF, 1]);
    // api_key in the query works for a GET like other media routes
    let r =
        t.w.send(get(&format!(
            "/Videos/{id}/Trickplay/320/0.jpg?api_key={tok}"
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_sheets_widths_and_words_are_not_served() {
    let t = setup();
    make_set(&t, t.w.movie, 320);
    let (id, tok) = (t.w.movie, t.w.login("alice").await);
    for p in [
        format!("/Videos/{id}/Trickplay/320/2.jpg"),
        format!("/Videos/{id}/Trickplay/640/0.jpg"),
        format!("/Videos/{id}/Trickplay/640/tiles.m3u8"),
        format!("/Videos/{id}/Trickplay/abc/0.jpg"),
        format!("/Videos/{id}/Trickplay/320/x.jpg"),
        format!("/Videos/{id}/Trickplay/320/..%2F..%2Fetc%2Fpasswd.jpg"),
        format!("/Videos/{id}/Trickplay/-1/0.jpg"),
    ] {
        let r = t.w.send(get(&p).token(&tok)).await;
        assert!(r.status.is_client_error(), "{p}: {}", r.status);
    }
}

#[tokio::test]
async fn hidden_items_have_no_trickplay_and_no_segments() {
    let t = setup();
    make_set(&t, t.w.secret_movie, 320);
    t.segs
        .replace(
            t.w.secret_movie,
            SegmentSource::Chapter,
            1,
            vec![seg(t.w.secret_movie, SegmentKind::Intro, 0, 1000)],
        )
        .unwrap();
    let (sid, bob) = (t.w.secret_movie, t.w.login("bob").await);
    for p in [
        format!("/Videos/{sid}/Trickplay/320/tiles.m3u8"),
        format!("/Videos/{sid}/Trickplay/320/0.jpg"),
        format!("/MediaSegments/{sid}"),
    ] {
        assert_eq!(
            t.w.send(get(&p).token(&bob)).await.status,
            StatusCode::NOT_FOUND,
            "{p}"
        );
    }
}

#[tokio::test]
async fn a_parental_rating_limit_hides_trickplay_and_segments() {
    let t = setup();
    make_set(&t, t.w.movie, 320);
    t.segs
        .replace(
            t.w.movie,
            SegmentSource::Chapter,
            1,
            vec![seg(t.w.movie, SegmentKind::Intro, 0, 1000)],
        )
        .unwrap();
    let (id, bob) = (t.w.movie, t.w.login("bob").await);
    let paths = [
        format!("/Videos/{id}/Trickplay/320/tiles.m3u8"),
        format!("/Videos/{id}/Trickplay/320/0.jpg"),
        format!("/MediaSegments/{id}"),
    ];
    for p in &paths {
        assert_eq!(
            t.w.send(get(p).token(&bob)).await.status,
            StatusCode::OK,
            "{p}"
        );
    }
    engine_domain::UserRepo::set_policy(
        &t.w.repos,
        t.w.bob,
        engine_domain::Policy {
            enable_all_folders: true,
            parental_rating: Some("PG".into()),
            ..engine_domain::Policy::default()
        },
    )
    .unwrap();
    // the fake movie has no rating: with a limit it is hidden
    for p in &paths {
        assert_eq!(
            t.w.send(get(p).token(&bob)).await.status,
            StatusCode::NOT_FOUND,
            "{p}"
        );
    }
}

fn seg(item: Id, kind: SegmentKind, s: i64, e: i64) -> MediaSegment {
    MediaSegment {
        id: engine_auth::fresh_id(),
        item_id: item,
        kind,
        start_ms: s,
        end_ms: e,
        source: SegmentSource::Chapter,
        confidence: 90,
    }
}

#[tokio::test]
async fn segments_are_listed_and_filtered_by_type() {
    let t = setup();
    let id = t.w.movie;
    t.segs
        .replace(
            id,
            SegmentSource::Chapter,
            1,
            vec![
                seg(id, SegmentKind::Outro, 90_000, 100_000),
                seg(id, SegmentKind::Intro, 5_000, 35_000),
            ],
        )
        .unwrap();
    let tok = t.w.login("alice").await;
    let r =
        t.w.send(get(&format!("/MediaSegments/{id}")).token(&tok))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["TotalRecordCount"], 2);
    assert_eq!(j["StartIndex"], 0);
    assert_eq!(j["Items"][0]["Type"], "Intro");
    assert_eq!(j["Items"][0]["StartTicks"], 50_000_000_i64);
    assert_eq!(j["Items"][0]["EndTicks"], 350_000_000_i64);
    assert_eq!(
        j["Items"][0]["ItemId"].as_str().unwrap().replace('-', ""),
        id.to_string().replace('-', "")
    );
    let r =
        t.w.send(get(&format!("/MediaSegments/{id}?includeSegmentTypes=Outro")).token(&tok))
            .await;
    assert_eq!(r.json()["Items"].as_array().unwrap().len(), 1);
    assert_eq!(r.json()["Items"][0]["Type"], "Outro");
}

#[tokio::test]
async fn the_item_lists_its_trickplay_sets() {
    let t = setup();
    make_set(&t, t.w.movie, 320);
    let (id, tok) = (t.w.movie, t.w.login("alice").await);
    let r = t.w.send(get(&format!("/Items/{id}")).token(&tok)).await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let tp = &j["Trickplay"];
    // Clients look the sets up by `MediaSources[].Id` (Swiftly Player, jellyfin-web).
    let source = j["MediaSources"][0]["Id"].as_str().unwrap();
    let one = &tp[source];
    assert!(
        one.is_object(),
        "Trickplay keyed by the source id {source}: {tp}"
    );
    assert_eq!(one["320"]["Width"], 320);
    assert_eq!(one["320"]["Height"], 180);
    assert_eq!(one["320"]["TileWidth"], 10);
    assert_eq!(one["320"]["ThumbnailCount"], 130);
    assert_eq!(one["320"]["Interval"], 10_000);
    assert_eq!(one["320"]["Bandwidth"], 4242);
}

/// WP-T2: the list routes carry `Trickplay` too, but only when `Fields=Trickplay` is asked, and
/// under the same key as the detail call (the source id).
#[tokio::test]
async fn list_routes_carry_trickplay_only_when_asked() {
    let t = setup();
    make_set(&t, t.w.movie, 320);
    let (id, tok) = (t.w.movie, t.w.login("alice").await);
    let uid = t.w.alice;
    let detail =
        t.w.send(get(&format!("/Items/{id}")).token(&tok))
            .await
            .json();
    let source = detail["MediaSources"][0]["Id"].as_str().unwrap().to_owned();
    for path in [
        format!("/Items?Ids={id}&Fields=Trickplay"),
        format!("/Users/{uid}/Items?Ids={id}&Fields=Trickplay"),
        format!("/Items?Ids={id}&Fields=MediaSources,Trickplay"),
    ] {
        let r = t.w.send(get(&path).token(&tok)).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        let j = r.json();
        let one = &j["Items"][0]["Trickplay"][&source]["320"];
        assert_eq!(one["Width"], 320, "{path}: {j}");
        assert_eq!(one["ThumbnailCount"], 130, "{path}");
        assert_eq!(one["Bandwidth"], 4242, "{path}");
    }
    // not asked: no field, and no disk read behind it
    for path in [
        format!("/Items?Ids={id}"),
        format!("/Users/{uid}/Items?Ids={id}"),
    ] {
        let j = t.w.send(get(&path).token(&tok)).await.json();
        assert!(j["Items"][0].get("Trickplay").is_none(), "{path}: {j}");
    }
}

#[tokio::test]
async fn a_list_row_without_a_set_has_no_trickplay_key() {
    let t = setup();
    let (id, tok) = (t.w.movie, t.w.login("alice").await);
    let j =
        t.w.send(get(&format!("/Items?Ids={id}&Fields=Trickplay")).token(&tok))
            .await
            .json();
    assert_eq!(j["Items"].as_array().unwrap().len(), 1);
    assert!(j["Items"][0].get("Trickplay").is_none(), "{j}");
}

/// Going on to the next episode from the start of the credits: the finished one is seen, however
/// long its credits are. The fixtures are 100 seconds long, so this one gets 40 minutes.
#[tokio::test]
async fn who_leaves_in_the_credits_has_seen_the_title() {
    use engine_domain::FileRepo;
    const MIN: i64 = 60_000;
    let t = setup();
    let id = t.w.movie;
    let file = file_of(&t.w, id);
    let mut info = FileRepo::media_info(&t.w.repos, file).unwrap().unwrap();
    info.duration_ms = Some(40 * MIN);
    FileRepo::set_probe(&t.w.repos, file, info).unwrap();
    let tok = t.w.login("alice").await;
    let report =
        async |path: &str, at: i64| {
            let r =
                t.w.send(get(path).method(axum::http::Method::POST).token(&tok).json(
                    serde_json::json!({"ItemId": id.to_string(), "PositionTicks": at * 10_000}),
                ))
                .await;
            assert_eq!(r.status, StatusCode::NO_CONTENT);
            let r = t.w.send(get(&format!("/Items/{id}")).token(&tok)).await;
            let d = &r.json()["UserData"];
            (
                d["Played"].as_bool().unwrap(),
                d["PlaybackPositionTicks"].as_i64().unwrap() / 10_000,
            )
        };
    let mark = |from: i64, to: i64| {
        let v = vec![seg(id, SegmentKind::Outro, from, to)];
        t.segs.replace(id, SegmentSource::Chapter, 1, v).unwrap();
    };
    let stop = "/Sessions/Playing/Stopped";
    let at = 35 * MIN;
    for (from, to, why) in [
        (15 * MIN, 40 * MIN, "a wrong mark far from the end"),
        (34 * MIN, 37 * MIN, "a scene follows"),
        (34 * MIN, 45 * MIN, "the mark of a longer version"),
    ] {
        mark(from, to);
        assert_eq!(report(stop, at).await, (false, at), "{why}");
    }
    mark(35 * MIN, 40 * MIN);
    assert_eq!(
        report(stop, 34 * MIN).await,
        (false, 34 * MIN),
        "before them"
    );
    assert_eq!(report(stop, at - 400).await, (true, 0));
}
