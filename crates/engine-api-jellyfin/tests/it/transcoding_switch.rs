//! TC-1: the transcoding master switch as a Jellyfin client sees it, and "off means no ffmpeg".
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::SettingRepo;
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
use serde_json::{Value, json};

fn manager(tag: &str) -> TranscodeManager {
    let root = std::env::temp_dir().join(format!("engine-tc1-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    )
}

fn set_switch(w: &World, on: bool) {
    SettingRepo::set(&w.repos, "transcoding.enabled", json!(on), 1).unwrap();
}

/// The test file is H.264 + E-AC3 in Matroska. A client that takes only HEVC/AAC in MP4 needs a
/// full video conversion; one that takes H.264 in MP4 only needs the audio converted.
fn profile(uid: &str, video: &str, audio: &str) -> Value {
    json!({"UserId": uid, "EnableDirectPlay": true, "EnableTranscoding": true, "DeviceProfile": {
        "Name": "t",
        "DirectPlayProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": video, "AudioCodec": audio}],
        "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                                 "VideoCodec": video, "AudioCodec": audio}]}})
}

async fn playback_info(w: &World, token: &str, p: Value) -> Value {
    let r = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .method(Method::POST)
                .token(token)
                .json(p),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()
}

#[tokio::test]
async fn off_gives_no_transcoding_url_and_an_error_code_on_is_unchanged() {
    let w = world_with(|c| c.with_transcoder(manager("pbi")));
    let token = w.login("alice").await;
    let uid = w.alice.to_string();

    // On: a video conversion is offered, as before.
    let on = playback_info(&w, &token, profile(&uid, "hevc", "aac")).await;
    assert!(on["MediaSources"][0]["TranscodingUrl"].is_string(), "{on}");
    assert!(on.get("ErrorCode").is_none_or(Value::is_null));

    // Off: nothing to convert with, and the client is told "no compatible stream".
    set_switch(&w, false);
    let off = playback_info(&w, &token, profile(&uid, "hevc", "aac")).await;
    assert_eq!(off["ErrorCode"], "NoCompatibleStream", "{off}");
    assert!(
        off["MediaSources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["TranscodingUrl"].is_null() && m["SupportsTranscoding"] == false)
    );

    // Off, but only the audio needs converting: still offered (no video encode).
    let audio_only = playback_info(&w, &token, profile(&uid, "h264", "aac")).await;
    assert!(
        audio_only["MediaSources"][0]["TranscodingUrl"].is_string(),
        "{audio_only}"
    );
    assert!(
        audio_only["MediaSources"][0]["TranscodingUrl"]
            .as_str()
            .unwrap()
            .contains("VideoCodec=copy")
    );
}

fn have_ffmpeg() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok()
    })
}

#[tokio::test]
async fn off_never_starts_ffmpeg_for_a_video_conversion() {
    if !have_ffmpeg() {
        return;
    }
    let m = manager("spawn");
    let m2 = m.clone();
    let w = world_with(move |c| c.with_transcoder(m2));
    let file = w.root.join("movies/Movie (2020).mkv");
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=6:size=320x180:rate=25",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
        ])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .args([
            "-x264-params",
            "keyint=50:min-keyint=50:scenecut=0",
            "-c:a",
            "aac",
        ])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let token = w.login("alice").await;
    let id = w.movie;
    set_switch(&w, false);

    // A forced H.264 conversion is refused with the reason; no session, no process.
    let q = "PlaySessionId=conv&VideoCodec=h264&AudioCodec=aac";
    for p in [
        format!("/Videos/{id}/master.m3u8?{q}"),
        format!("/Videos/{id}/main.m3u8?{q}"),
        format!("/Videos/{id}/hls1/main/0.mp4?{q}"),
    ] {
        let r = w.send(get(&p).token(&token)).await;
        assert!(r.status.is_client_error(), "{p}: {}", r.status);
        assert!(
            String::from_utf8_lossy(&r.body).contains("ausgeschaltet"),
            "{p}: the reason reaches the client"
        );
    }
    assert_eq!(m.session_count(), 0);
    assert_eq!(
        m.job_starts(),
        0,
        "no ffmpeg for a video conversion while the switch is off"
    );

    // A remux still works and does start ffmpeg (so the counter above means something).
    let q = "PlaySessionId=remux&VideoCodec=copy&AudioCodec=aac";
    let r = w
        .send(get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&token))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w
        .send(get(&format!("/Videos/{id}/hls1/main/0.mp4?{q}")).token(&token))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(m.job_starts(), 1);

    // On again: the same forced conversion is accepted.
    set_switch(&w, true);
    let q = "PlaySessionId=conv2&VideoCodec=h264&AudioCodec=aac";
    let r = w
        .send(get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&token))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn the_first_non_swiftly_client_sets_the_hint_once_and_never_turns_transcoding_on() {
    let w = world();
    set_switch(&w, false);
    assert!(!w.core.transcoding_hint());
    let login = |client: &'static str, dev: &'static str| {
        let w = &w;
        async move {
            let mut rq = get("/Users/AuthenticateByName");
            rq.headers.clear();
            let r = w
                .send(
                    rq.method(Method::POST)
                        .header(
                            "authorization",
                            &format!("MediaBrowser Client=\"{client}\", Device=\"t\", DeviceId=\"{dev}\", Version=\"1\""),
                        )
                        .json(json!({"Username": "alice", "Pw": "secret-pass"})),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
        }
    };
    // A Swiftly app does not count.
    login("Swiftly Player", "d1").await;
    assert!(!w.core.transcoding_hint());
    login("Findroid", "d2").await;
    assert!(
        w.core.transcoding_hint(),
        "a foreign client came while transcoding is off"
    );
    assert!(
        !w.core.transcoding_enabled(),
        "the hint never switches it on"
    );
    // Switching it on hides the hint.
    set_switch(&w, true);
    assert!(!w.core.transcoding_hint());
}

#[tokio::test]
async fn upgrade_keeps_transcoding_on_for_an_existing_install_and_a_fresh_one_stays_off() {
    // Existing install (libraries and people) without the setting: written once as true.
    let w = world();
    SettingRepo::remove(&w.repos, "transcoding.enabled").unwrap();
    assert!(!w.core.transcoding_enabled(), "no row = the default, off");
    assert!(w.core.init_transcoding_setting().unwrap());
    assert!(w.core.transcoding_enabled());
    assert_eq!(
        SettingRepo::get(&w.repos, "transcoding.enabled").unwrap(),
        Some(json!(true))
    );
    assert!(!w.core.init_transcoding_setting().unwrap(), "only once");
    // An explicit off from the admin is never overwritten.
    set_switch(&w, false);
    assert!(!w.core.init_transcoding_setting().unwrap());
    assert!(!w.core.transcoding_enabled());

    // Fresh install: nothing there, nothing written, stays off.
    let fresh = engine_testkit::FakeRepos::new();
    let core = engine_core::Core::new(
        engine_core::Repos::from_one(fresh.clone()),
        engine_core::CoreConfig {
            server_id: engine_domain::Id::from_bytes([1; 16]),
            server_name: "fresh".into(),
            quick_connect_enabled: true,
        },
    );
    assert!(!core.init_transcoding_setting().unwrap());
    assert!(!core.transcoding_enabled());
    assert_eq!(
        SettingRepo::get(&fresh, "transcoding.enabled").unwrap(),
        None
    );
}

#[tokio::test]
async fn fresh_install_stays_off_after_setup_and_restart() {
    use engine_domain::{LibraryKind, LibraryRepo, NewLibrary, NewUser, Policy, UserRepo};
    let fresh = engine_testkit::FakeRepos::new();
    let start = || {
        engine_core::Core::new(
            engine_core::Repos::from_one(fresh.clone()),
            engine_core::CoreConfig {
                server_id: engine_domain::Id::from_bytes([2; 16]),
                server_name: "fresh".into(),
                quick_connect_enabled: true,
            },
        )
    };
    // First start: empty, so nothing to keep on.
    let core = start();
    assert!(!core.init_transcoding_setting().unwrap());
    assert!(!core.transcoding_enabled());
    // Setup wizard: a library and an admin are created.
    LibraryRepo::create(
        &fresh,
        NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            roots: vec![std::env::temp_dir()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    UserRepo::create(
        &fresh,
        NewUser {
            name: "admin".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 2,
        },
    )
    .unwrap();
    // Restart: the startup step runs again and must not read the setup as an upgrade.
    let core = start();
    assert!(!core.init_transcoding_setting().unwrap());
    assert!(!core.transcoding_enabled(), "a restart must keep it off");
    assert_eq!(
        SettingRepo::get(&fresh, "transcoding.enabled").unwrap(),
        None
    );
}

/// The person's language with a converter: the track she asked for in her settings comes, also when
/// this client cannot decode it; who may not convert hears the file's default instead of an error.
#[tokio::test]
async fn the_persons_language_is_converted_but_never_costs_the_film() {
    use engine_domain::{FileRepo, ItemRepo, StreamKind, StreamRow, UserRepo};
    let w = world_with(|c| c.with_transcoder(manager("lang")));
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    let file = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap().files[0].id;
    let mut info = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    info.streams.retain(|s| s.kind == Some(StreamKind::Video));
    for (idx, codec, language) in [(1, "aac", "eng"), (2, "eac3", "deu")] {
        info.streams.push(StreamRow {
            idx,
            kind: Some(StreamKind::Audio),
            codec: Some(codec.into()),
            language: Some(language.into()),
            is_default: idx == 1,
            ..StreamRow::default()
        });
    }
    FileRepo::set_probe(&w.repos, file, info).unwrap();
    let ask = |audio: Option<i32>| {
        let mut p = profile(&uid, "h264", "aac");
        p["DeviceProfile"]["DirectPlayProfiles"][0]["Container"] = json!("matroska");
        p["AudioStreamIndex"] = json!(audio);
        p
    };
    let direct = |v: &Value| v["MediaSources"][0]["SupportsDirectPlay"] == true;
    let sound = |v: &Value| v["MediaSources"][0]["DefaultAudioStreamIndex"].clone();

    let v = playback_info(&w, &token, ask(None)).await;
    assert!(direct(&v) && sound(&v) == 1, "no wish: {v}");
    let wish = json!({"AudioLanguagePreference": "de"});
    UserRepo::set_config(&w.repos, w.alice, wish).unwrap();
    let v = playback_info(&w, &token, ask(None)).await;
    assert_eq!(sound(&v), 2);
    let url = v["MediaSources"][0]["TranscodingUrl"].as_str().unwrap();
    assert!(
        url.contains("AudioStreamIndex=2") && url.contains("VideoCodec=copy"),
        "{url}"
    );
    // The app says English: exactly what it got before.
    let v = playback_info(&w, &token, ask(Some(1))).await;
    assert!(direct(&v) && sound(&v) == 1, "{v}");
    // No right to convert.
    let mut p = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    p.enable_transcoding = false;
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
    let v = playback_info(&w, &token, ask(None)).await;
    assert!(direct(&v) && sound(&v) == 1, "{v}");
}
