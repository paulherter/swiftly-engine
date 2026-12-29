//! Remote control and hand-over as Swiftly Player does them: the TV signs in, reports what it can
//! do (`Sessions/Capabilities/Full`), opens `/socket?ApiKey=..&deviceId=..`; the phone lists the
//! sessions it may control, tells the TV who takes over (`Message`), starts the title
//! (`Playing?playCommand=PlayNow`) and steers it (`Playing/{Pause,Unpause,Seek,Stop}`, `Command`).
//! The TV's socket must carry each of them in Jellyfin's shape.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{self, get, get_dev};

use std::time::Duration;

use axum::http::{Method, StatusCode};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn sign_in(w: &common::World, device: &str) -> String {
    let r = w
        .send(
            get_dev("/Users/AuthenticateByName", device)
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()["AccessToken"].as_str().unwrap().to_owned()
}

async fn sessions(w: &common::World, token: &str, within: u32) -> Vec<Value> {
    let r = w
        .send(
            get(&format!(
                "/Sessions?controllableByUserId={}&activeWithinSeconds={within}",
                w.alice
            ))
            .token(token),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json().as_array().unwrap().clone()
}

fn entry<'a>(list: &'a [Value], device: &str) -> &'a Value {
    list.iter()
        .find(|s| s["DeviceId"] == device)
        .unwrap_or_else(|| panic!("no session for {device}"))
}

async fn next_json<S>(ws: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("a message in time")
        .expect("open")
        .expect("ok");
    match m {
        Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
        other => panic!("unexpected {other:?}"),
    }
}

async fn post(w: &common::World, token: &str, uri: &str, body: Value) {
    let r = w
        .send(get(uri).method(Method::POST).token(token).json(body))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{uri}");
}

#[tokio::test]
async fn phone_controls_the_tv_through_its_socket() {
    let w = common::world();
    let tv = sign_in(&w, "tv-1").await;
    let phone = sign_in(&w, "phone-1").await;
    // what the player reports at start (swiftly-jellyfin sessions.rs SUPPORTED_COMMANDS)
    post(
        &w,
        &tv,
        "/Sessions/Capabilities/Full",
        json!({
            "PlayableMediaTypes": ["Video", "Audio"],
            "SupportedCommands": ["Play", "PlayState", "DisplayMessage", "SetVolume"],
            "SupportsMediaControl": true,
            "SupportsPersistentIdentifier": true,
        }),
    )
    .await;

    // No socket yet: reported, but not controllable (as Jellyfin).
    let list = sessions(&w, &phone, 120).await;
    assert_eq!(entry(&list, "tv-1")["SupportsRemoteControl"], false);
    assert_eq!(
        entry(&list, "tv-1")["PlayableMediaTypes"],
        json!(["Video", "Audio"])
    );

    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    // `ApiKey`, not `api_key`: the spelling the player's socket address uses
    let url = format!("ws://{addr}/socket?ApiKey={tv}&deviceId=tv-1");
    let (mut ws, _) = tokio_tungstenite::connect_async(url.into_client_request().unwrap())
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");

    let list = sessions(&w, &phone, 120).await;
    let tv_entry = entry(&list, "tv-1");
    assert_eq!(tv_entry["SupportsRemoteControl"], true);
    assert_eq!(tv_entry["SupportsMediaControl"], true);
    assert_eq!(tv_entry["SupportedCommands"][2], "DisplayMessage");
    // the phone reported nothing: it is listed, but nobody can steer it
    assert_eq!(entry(&list, "phone-1")["SupportsRemoteControl"], false);
    let id = tv_entry["Id"].as_str().unwrap().to_owned();

    // the hand-over notice
    post(
        &w,
        &phone,
        &format!("/Sessions/{id}/Message"),
        json!({"Header": "Swiftly-Uebernahme", "Text": "iPhone", "TimeoutMs": 1000}),
    )
    .await;
    let m = next_json(&mut ws).await;
    assert_eq!(m["MessageType"], "GeneralCommand");
    assert_eq!(m["Data"]["Name"], "DisplayMessage");
    assert_eq!(m["Data"]["Arguments"]["Header"], "Swiftly-Uebernahme");
    assert_eq!(m["Data"]["Arguments"]["Text"], "iPhone");

    // the title, with position and tracks
    let movie = w.movie;
    post(
        &w,
        &phone,
        &format!(
            "/Sessions/{id}/Playing?playCommand=PlayNow&itemIds={movie}&startPositionTicks=600000000&mediaSourceId={movie}&audioStreamIndex=1&subtitleStreamIndex=-1"
        ),
        json!({}),
    )
    .await;
    let m = next_json(&mut ws).await;
    assert_eq!(m["MessageType"], "Play");
    assert_eq!(m["Data"]["PlayCommand"], "PlayNow");
    assert_eq!(m["Data"]["ItemIds"][0], movie.to_string());
    assert_eq!(m["Data"]["StartPositionTicks"], 600_000_000);
    assert_eq!(m["Data"]["AudioStreamIndex"], 1);
    assert_eq!(m["Data"]["SubtitleStreamIndex"], -1);
    assert_eq!(m["Data"]["MediaSourceId"], movie.to_string());

    // steering: each play-state command, both spellings of the seek query
    for command in [
        "Pause",
        "Unpause",
        "PlayPause",
        "NextTrack",
        "PreviousTrack",
        "Stop",
    ] {
        post(
            &w,
            &phone,
            &format!("/Sessions/{id}/Playing/{command}"),
            json!({}),
        )
        .await;
        let m = next_json(&mut ws).await;
        assert_eq!(m["MessageType"], "Playstate", "{command}");
        assert_eq!(m["Data"]["Command"], command);
    }
    for q in ["SeekPositionTicks", "seekPositionTicks"] {
        post(
            &w,
            &phone,
            &format!("/Sessions/{id}/Playing/Seek?{q}=1234"),
            json!({}),
        )
        .await;
        let m = next_json(&mut ws).await;
        assert_eq!(m["Data"]["Command"], "Seek");
        assert_eq!(m["Data"]["SeekPositionTicks"], 1234);
    }
    post(
        &w,
        &phone,
        &format!("/Sessions/{id}/Command"),
        json!({"Name": "SetVolume", "Arguments": {"Volume": "40"}}),
    )
    .await;
    let m = next_json(&mut ws).await;
    assert_eq!(m["MessageType"], "GeneralCommand");
    assert_eq!(m["Data"]["Name"], "SetVolume");
    assert_eq!(m["Data"]["Arguments"]["Volume"], "40");

    // somebody else's device and unknown ones are not found; a wrong command is a plain 400
    let r = w
        .send(
            get("/Sessions/00000000000000000000000000000001/Playing/Pause")
                .method(Method::POST)
                .token(&phone),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(
            get(&format!("/Sessions/{id}/Playing/Explode"))
                .method(Method::POST)
                .token(&phone),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

// Back-dated listens and the user-data read the player uses for "watched" and "last played".
#[tokio::test]
async fn user_data_reads_and_back_dated_plays() {
    let w = common::world();
    let token = w.login("alice").await;
    let movie = w.movie;
    let data = |t: &str| {
        let t = t.to_owned();
        let w = &w;
        async move {
            let r = w
                .send(get(&format!("/UserItems/{movie}/UserData?userId={}", w.alice)).token(&t))
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.json()
        }
    };
    let d = data(&token).await;
    assert_eq!(d["Played"], false);
    assert_eq!(d["PlayCount"], 0);
    // the legacy spelling answers the same
    let r = w
        .send(get(&format!("/Users/{}/Items/{movie}/UserData", w.alice)).token(&token))
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // `datePlayed`: a listen that happened offline counts at its own time
    let r = w
        .send(
            get(&format!(
                "/UserPlayedItems/{movie}?userId={}&datePlayed=2026-12-01T10:00:00Z",
                w.alice
            ))
            .method(Method::POST)
            .token(&token),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let d = data(&token).await;
    assert_eq!(d["Played"], true);
    assert!(
        d["LastPlayedDate"]
            .as_str()
            .unwrap()
            .starts_with("2026-12-01T10:00:00"),
        "{d}"
    );

    // `LastPlayedDate` in the body moves the date alone
    let r = w
        .send(
            get(&format!("/UserItems/{movie}/UserData?userId={}", w.alice))
                .method(Method::POST)
                .token(&token)
                .json(json!({"LastPlayedDate": "2026-11-30T08:30:00.000Z"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let d = data(&token).await;
    assert_eq!(d["Played"], true);
    assert!(
        d["LastPlayedDate"]
            .as_str()
            .unwrap()
            .starts_with("2026-11-30T08:30:00"),
        "{d}"
    );

    // the similar-artists route answers (an item that is no artist just has no kin here)
    let r = w
        .send(
            get(&format!(
                "/Artists/{movie}/Similar?userId={}&Limit=5",
                w.alice
            ))
            .token(&token),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json()["Items"].is_array());
}

// Music Connect: what a player adds to its reports (queue, repeat, order, entry) is what another
// device shows and steers.
#[tokio::test]
async fn another_device_sees_the_queue_repeat_and_order_of_a_player() {
    let w = common::world();
    let tv = sign_in(&w, "tv-1").await;
    let phone = sign_in(&w, "phone-1").await;
    let movie = w.movie;
    let report = |path: &str, body: Value| {
        let r = get(path).method(Method::POST).token(&tv).json(body);
        w.send(r)
    };
    let body = json!({
        "ItemId": movie.to_string(), "PositionTicks": 50_000_000, "IsPaused": false, "CanSeek": true,
        "PlayMethod": "DirectPlay", "RepeatMode": "RepeatAll", "PlaybackOrder": "Shuffle",
        "VolumeLevel": 40, "IsMuted": false, "PlaylistItemId": "playlistItem1",
        "NowPlayingQueue": [
            {"Id": movie.to_string(), "PlaylistItemId": "playlistItem0"},
            {"Id": movie.to_string(), "PlaylistItemId": "playlistItem1"},
            {"Id": "not-an-id", "PlaylistItemId": "playlistItem2"},
        ],
    });
    // the report is accepted whatever one queue entry looks like
    assert_eq!(
        report("/Sessions/Playing", body.clone()).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        report("/Sessions/Playing/Progress", body).await.status,
        StatusCode::NO_CONTENT
    );
    let list = sessions(&w, &phone, 960).await;
    let tv = entry(&list, "tv-1");
    assert_eq!(tv["PlayState"]["RepeatMode"], "RepeatAll");
    assert_eq!(tv["PlayState"]["PlaybackOrder"], "Shuffle");
    assert_eq!(tv["PlayState"]["VolumeLevel"], 40);
    assert_eq!(tv["PlaylistItemId"], "playlistItem1");
    let queue = tv["NowPlayingQueue"].as_array().unwrap();
    assert_eq!(
        queue.len(),
        2,
        "the entry without a real id is left out: {queue:?}"
    );
    assert_eq!(queue[1]["Id"], movie.to_string());
    assert_eq!(queue[1]["PlaylistItemId"], "playlistItem1");
    // a device that plays nothing has no queue
    assert_eq!(entry(&list, "phone-1")["NowPlayingQueue"], json!([]));
}

/// The position another device reads from `/Sessions` while the phone plays (PLAYER-1 finding 4).
/// Swiftly Player reports `Playing` once the first picture shows, then `Playing/Progress` every
/// 10 s (swiftly-rules playback_tick REPORT_SPACING); Jellyfin's session moves the position on by
/// the clock between two reports (`SessionInfo.StartAutomaticProgress`, 1 s per second, not while
/// paused, never past the runtime), so a reader sees the playing position, not the last report.
#[tokio::test]
async fn sessions_position_follows_the_clock_between_progress_reports() {
    use std::sync::atomic::Ordering;
    let w = common::world();
    let phone = sign_in(&w, "phone-1").await;
    let movie = w.movie.to_string();
    let sec = 10_000_000_i64;
    // the Player's body (swiftly-jellyfin reporting.rs ProgressBody)
    let body = |pos: i64, paused: bool| {
        json!({"ItemId": movie, "PlaySessionId": "ps-1", "PositionTicks": pos,
               "IsPaused": paused, "MediaSourceId": movie, "PlayMethod": "DirectPlay",
               "CanSeek": true, "AudioStreamIndex": 1})
    };
    let pos_of = |list: &[Value]| entry(list, "phone-1")["PlayState"]["PositionTicks"].as_i64();

    post(&w, &phone, "/Sessions/Playing", body(0, false)).await;
    w.clock.fetch_add(4_000, Ordering::SeqCst);
    let list = sessions(&w, &phone, 120).await;
    assert_eq!(pos_of(&list), Some(4 * sec), "4 s after the start report");

    w.clock.fetch_add(6_000, Ordering::SeqCst);
    post(
        &w,
        &phone,
        "/Sessions/Playing/Progress",
        body(10 * sec, false),
    )
    .await;
    w.clock.fetch_add(5_000, Ordering::SeqCst);
    let list = sessions(&w, &phone, 120).await;
    assert_eq!(pos_of(&list), Some(15 * sec), "5 s after the 10 s report");

    // paused: the position stays where it was reported
    post(
        &w,
        &phone,
        "/Sessions/Playing/Progress",
        body(15 * sec, true),
    )
    .await;
    w.clock.fetch_add(8_000, Ordering::SeqCst);
    let list = sessions(&w, &phone, 120).await;
    assert_eq!(pos_of(&list), Some(15 * sec), "paused");
    assert_eq!(entry(&list, "phone-1")["PlayState"]["IsPaused"], true);

    // never past the runtime (the fixture probes 100 s)
    post(
        &w,
        &phone,
        "/Sessions/Playing/Progress",
        body(97 * sec, false),
    )
    .await;
    w.clock.fetch_add(10_000, Ordering::SeqCst);
    let list = sessions(&w, &phone, 120).await;
    assert_eq!(pos_of(&list), Some(100 * sec), "capped at the runtime");
}
