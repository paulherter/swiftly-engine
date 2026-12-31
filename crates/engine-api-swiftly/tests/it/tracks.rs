//! The person's language decides which sound and which subtitle a film starts with, and both APIs
//! say the same: the Jellyfin one as the default tracks of a source, `/playback/plan` as the track
//! it plans with.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::{FileRepo, Id, ItemRepo, StreamKind, StreamRow, UserRepo};
use serde_json::{Value, json};

use crate::common::{World, get, world};

fn track(idx: u32, kind: StreamKind, codec: &str, language: &str) -> StreamRow {
    StreamRow {
        idx,
        kind: Some(kind),
        codec: Some(codec.into()),
        language: Some(language.into()),
        ..StreamRow::default()
    }
}

/// English default (1), a German commentary (2), the German film sound (3); subtitles: English
/// default (4), German full (5), German forced (6).
fn streams() -> Vec<StreamRow> {
    use StreamKind::{Audio, Subtitle, Video};
    let mut all = vec![
        track(0, Video, "h264", "und"),
        track(1, Audio, "aac", "eng"),
        track(2, Audio, "aac", "deu"),
        track(3, Audio, "aac", "deu"),
        track(4, Subtitle, "subrip", "eng"),
        track(5, Subtitle, "subrip", "ger"),
        track(6, Subtitle, "subrip", "deu"),
    ];
    all[1].is_default = true;
    all[2].title = Some("Audiokommentar des Regisseurs".into());
    all[4].is_default = true;
    all[6].is_forced = true;
    all
}

fn set_streams(w: &World, item: Id, streams: Vec<StreamRow>) {
    let file = ItemRepo::by_id(&w.repos, item).unwrap().unwrap().files[0].id;
    let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    i.streams = streams;
    FileRepo::set_probe(&w.repos, file, i).unwrap();
}

fn configure(w: &World, config: Value) {
    UserRepo::set_config(&w.repos, w.alice, config).unwrap();
}

/// The same server seen by a Jellyfin app.
async fn jellyfin(w: &World, token: &str, uri: &str, body: Value) -> Value {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = axum::http::Request::post(uri)
        .header("x-emby-token", token)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let app = engine_api_jellyfin::router(w.core.clone());
    let r = app.oneshot(req).await.unwrap();
    assert!(r.status().is_success(), "{uri}: {}", r.status());
    let b = r.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&b).unwrap_or(Value::Null)
}

/// Sound and subtitle a Jellyfin app is told for `ask` (the `PlaybackInfo` body).
async fn app_picks(w: &World, t: &str, item: Id, ask: Value) -> (Option<u64>, Option<u64>) {
    let v = jellyfin(w, t, &format!("/Items/{item}/PlaybackInfo"), ask).await;
    let s = &v["MediaSources"][0];
    (
        s["DefaultAudioStreamIndex"].as_u64(),
        s["DefaultSubtitleStreamIndex"].as_u64(),
    )
}

async fn plan(w: &World, t: &str, item: Id, extra: Value) -> Value {
    let mut body = json!({
        "itemId": item.to_string(),
        "capabilities": {
            "containers": ["mkv"], "videoCodecs": ["h264"], "audioCodecs": ["aac"],
            "subtitles": ["vtt", "srt"], "maxHeight": 2160,
        },
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let r = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(t)
                .json(body),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    r.json()
}

/// What both APIs start with; they must agree.
async fn both(w: &World, t: &str, item: Id) -> (Option<u64>, Option<u64>) {
    let app = app_picks(w, t, item, json!({})).await;
    let p = plan(w, t, item, json!({})).await;
    let own = (p["audioIndex"].as_u64(), p["defaultSubtitleIndex"].as_u64());
    assert_eq!(app, own, "Jellyfin app and Swiftly plan");
    own
}

/// The sound both APIs start with.
async fn sound(w: &World, t: &str, item: Id) -> Option<u64> {
    let app = app_picks(w, t, item, json!({})).await.0;
    let own = plan(w, t, item, json!({})).await["audioIndex"].as_u64();
    assert_eq!(app, own, "Jellyfin app and Swiftly plan");
    own
}

#[tokio::test]
async fn a_german_person_gets_german_over_an_english_default() {
    let w = world();
    let t = w.login("alice").await;
    set_streams(&w, w.movie, streams());
    assert_eq!(sound(&w, &t, w.movie).await, Some(1), "no wish: the file");
    // Every spelling of the language; the commentary comes first in the file and is skipped.
    for code in ["de", "deu", "ger", "de-DE"] {
        configure(&w, json!({"AudioLanguagePreference": code}));
        assert_eq!(sound(&w, &t, w.movie).await, Some(3), "{code}");
    }
    // A language the file does not have: its own default.
    configure(&w, json!({"AudioLanguagePreference": "fra"}));
    assert_eq!(sound(&w, &t, w.movie).await, Some(1));
    // The detail page names the same track as the player.
    configure(&w, json!({"AudioLanguagePreference": "de"}));
    let app = engine_api_jellyfin::router(w.core.clone());
    let req = axum::http::Request::get(format!("/Items/{}", w.movie))
        .header("x-emby-token", &t)
        .body(axum::body::Body::empty())
        .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let b = http_body_util::BodyExt::collect(r.into_body())
        .await
        .unwrap()
        .to_bytes();
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["MediaSources"][0]["DefaultAudioStreamIndex"], 3);
}

#[tokio::test]
async fn an_explicit_choice_stays_what_it_was() {
    let w = world();
    let t = w.login("alice").await;
    set_streams(&w, w.movie, streams());
    for config in [
        json!({}),
        json!({"AudioLanguagePreference": "de", "SubtitleLanguagePreference": "de", "SubtitleMode": "Always"}),
    ] {
        configure(&w, config);
        for i in [1, 2, 3] {
            let p = plan(&w, &t, w.movie, json!({"audioIndex": i})).await;
            assert_eq!(p["audioIndex"], i);
            let ask = json!({"AudioStreamIndex": i, "SubtitleStreamIndex": 4});
            let got = app_picks(&w, &t, w.movie, ask).await;
            assert_eq!(got, (Some(i), Some(4)));
        }
        // "No subtitle" is a choice too.
        let ask = json!({"AudioStreamIndex": 1, "SubtitleStreamIndex": -1});
        assert_eq!(app_picks(&w, &t, w.movie, ask).await, (Some(1), None));
    }
}

#[tokio::test]
async fn play_default_audio_track_wins_when_the_person_set_it() {
    let w = world();
    let t = w.login("alice").await;
    set_streams(&w, w.movie, streams());
    configure(
        &w,
        json!({"AudioLanguagePreference": "de", "PlayDefaultAudioTrack": true}),
    );
    assert_eq!(sound(&w, &t, w.movie).await, Some(1));
    // Picking the language in Swiftly means it: the switch an import or an app left on goes.
    let r = w
        .send(
            get("/me/settings")
                .method(Method::PUT)
                .token(&t)
                .json(json!({"audioLanguagePreference": "de"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(sound(&w, &t, w.movie).await, Some(3));
    // An app that switches it on again is obeyed.
    let me = format!("/Users/{}/Configuration", w.alice);
    let on = json!({"AudioLanguagePreference": "de", "PlayDefaultAudioTrack": true});
    jellyfin(&w, &t, &me, on).await;
    assert_eq!(sound(&w, &t, w.movie).await, Some(1));
}

/// One film, one mode, the languages of the person: both APIs start with the subtitle `want`.
async fn subtitle(mode: &str, sound: &str, read: &str, streams: Vec<StreamRow>, want: Option<u64>) {
    let w = world();
    let t = w.login("alice").await;
    set_streams(&w, w.movie, streams);
    configure(
        &w,
        json!({"SubtitleMode": mode, "AudioLanguagePreference": sound, "SubtitleLanguagePreference": read}),
    );
    let app = app_picks(&w, &t, w.movie, json!({})).await.1;
    assert_eq!(app, want, "{mode} {sound} {read}: Jellyfin app");
    assert_eq!(both(&w, &t, w.movie).await.1, want);
}

#[tokio::test]
async fn subtitle_mode_default_goes_by_the_flags() {
    subtitle("Default", "de", "de", streams(), Some(4)).await;
    // No flagged default: the forced track.
    let mut plain = streams();
    plain[4].is_default = false;
    subtitle("Default", "", "", plain.clone(), Some(6)).await;
    plain[6].is_forced = false;
    subtitle("Default", "de", "de", plain, None).await;
}

#[tokio::test]
async fn subtitle_mode_always_shows_the_full_track_of_the_language() {
    subtitle("Always", "de", "de", streams(), Some(5)).await;
    // Only a forced one in the language; a language the file does not have.
    let mut few = streams();
    few[5].language = Some("fra".into());
    subtitle("Always", "de", "de", few, Some(6)).await;
    subtitle("Always", "de", "jpn", streams(), None).await;
}

#[tokio::test]
async fn subtitle_mode_only_forced_shows_forced_lines_of_the_language() {
    subtitle("OnlyForced", "de", "de", streams(), Some(6)).await;
    subtitle("OnlyForced", "de", "en", streams(), None).await;
    // A forced track without a language is good enough.
    let mut nameless = streams();
    nameless[6].language = Some("und".into());
    subtitle("OnlyForced", "de", "en", nameless, Some(6)).await;
}

#[tokio::test]
async fn subtitle_mode_none_shows_nothing() {
    subtitle("None", "de", "de", streams(), None).await;
}

#[tokio::test]
async fn subtitle_mode_smart_helps_only_with_a_foreign_sound() {
    // German sound for a German reader: only the forced lines.
    subtitle("Smart", "de", "de", streams(), Some(6)).await;
    // English sound: the full German track.
    subtitle("Smart", "en", "de", streams(), Some(5)).await;
}

async fn report(w: &World, t: &str, item: Id, audio: i32, sub: Option<i32>) {
    let mut body = json!({"ItemId": item, "PositionTicks": 10_000_000, "AudioStreamIndex": audio});
    if let Some(s) = sub {
        body["SubtitleStreamIndex"] = json!(s);
    }
    jellyfin(w, t, "/Sessions/Playing/Progress", body).await;
}

#[tokio::test]
async fn a_choice_is_remembered_for_the_series_in_every_app() {
    let w = world();
    let t = w.login("alice").await;
    for i in [w.movie, w.ep1] {
        set_streams(&w, i, streams());
    }
    // The next episode has its tracks in another order: the language counts, not the number.
    let mut other = streams();
    other[1].language = Some("fra".into());
    other[1].is_default = false;
    other[2] = track(2, StreamKind::Audio, "aac", "eng");
    set_streams(&w, w.ep2, other);

    // Switched off (the default): nothing is kept.
    let base = json!({"AudioLanguagePreference": "de", "SubtitleLanguagePreference": "de", "SubtitleMode": "Always"});
    configure(&w, base.clone());
    report(&w, &t, w.ep1, 1, Some(-1)).await;
    assert_eq!(both(&w, &t, w.ep1).await, (Some(3), Some(5)));

    let mut on = base;
    on["RememberAudioSelections"] = json!(true);
    on["RememberSubtitleSelections"] = json!(true);
    configure(&w, on.clone());
    // What starts by itself is no choice, and nothing is written.
    report(&w, &t, w.ep1, 3, Some(5)).await;
    let config = || UserRepo::get(&w.repos, w.alice).unwrap().unwrap().config;
    assert_eq!(config(), on);
    // English sound without subtitles in one episode: so starts the next one, a film does not.
    report(&w, &t, w.ep1, 1, Some(-1)).await;
    assert_eq!(both(&w, &t, w.ep1).await, (Some(1), None));
    assert_eq!(both(&w, &t, w.ep2).await, (Some(2), None));
    assert_eq!(both(&w, &t, w.movie).await, (Some(3), Some(5)));
    // An app that saves its settings neither sees nor loses the memory.
    let me = format!("/Users/{}/Configuration", w.alice);
    jellyfin(&w, &t, &me, on).await;
    assert_eq!(both(&w, &t, w.ep2).await, (Some(2), None));
    // Back to German.
    report(&w, &t, w.ep2, 3, Some(5)).await;
    assert_eq!(both(&w, &t, w.ep1).await, (Some(3), Some(5)));
}

#[tokio::test]
async fn the_track_for_the_deaf_stays_chosen_for_the_series() {
    let w = world();
    let t = w.login("alice").await;
    let mut both_kinds = streams();
    both_kinds[4].is_default = false;
    both_kinds[6].is_forced = false;
    both_kinds[6].is_hi = true;
    set_streams(&w, w.ep1, both_kinds.clone());
    // The next episode has the two the other way round.
    both_kinds[5].is_hi = true;
    both_kinds[6].is_hi = false;
    set_streams(&w, w.ep2, both_kinds);
    configure(
        &w,
        json!({"SubtitleLanguagePreference": "de", "SubtitleMode": "Always",
               "AudioLanguagePreference": "de", "RememberSubtitleSelections": true}),
    );
    assert_eq!(both(&w, &t, w.ep1).await.1, Some(5));
    report(&w, &t, w.ep1, 3, Some(6)).await;
    assert_eq!(both(&w, &t, w.ep1).await.1, Some(6));
    assert_eq!(both(&w, &t, w.ep2).await.1, Some(5));
    // And back to the plain one.
    report(&w, &t, w.ep2, 3, Some(6)).await;
    assert_eq!(both(&w, &t, w.ep2).await.1, Some(6));
    assert_eq!(both(&w, &t, w.ep1).await.1, Some(5));
}

/// German is wished for, but this player reads no DTS and nothing converts: the plan starts the
/// English sound. The player names it in every report; that is no choice.
#[tokio::test]
async fn a_sound_the_plan_fell_back_to_is_not_remembered_as_a_choice() {
    let w = world();
    let t = w.login("alice").await;
    let mut few = streams();
    few[2].language = Some("fra".into());
    few[2].title = None;
    few[3].codec = Some("dts".into());
    set_streams(&w, w.ep1, few);
    let on = json!({"AudioLanguagePreference": "de", "RememberAudioSelections": true});
    configure(&w, on.clone());
    let p = plan(&w, &t, w.ep1, json!({})).await;
    assert_eq!(p["audioIndex"], 1);
    let uri = format!(
        "/playback/{}/progress",
        p["playSessionId"].as_str().unwrap()
    );
    let hear = async |audio: u32| {
        let body = json!({"positionMs": 1000, "audioIndex": audio});
        let r = w
            .send(get(&uri).method(Method::POST).token(&t).json(body))
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        UserRepo::get(&w.repos, w.alice).unwrap().unwrap().config
    };
    assert_eq!(hear(1).await, on);
    // French, and back to English by hand: both are choices.
    let french = hear(2).await;
    assert_ne!(french, on);
    assert_ne!(hear(1).await, french);
}
