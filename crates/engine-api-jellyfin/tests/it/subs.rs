//! Subtitle routes: files next to the video are listed in `MediaStreams` and served as WebVTT;
//! text tracks inside the file are answered by a quick slice until the background job has extracted them in one ffmpeg run; nothing a request says reaches
//! a path (SECURITY.md 2.5, 2.18).
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::StatusCode;
use common::*;
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};

const SRT: &str =
    "1\n00:00:01,500 --> 00:00:03,000\nHello\n\n2\n00:00:04,000 --> 00:00:05,000\nBye\n";

fn sidecar(w: &World, name: &str, body: &[u8]) {
    std::fs::write(w.root.join("movies").join(name), body).unwrap();
}

async fn streams(w: &World, t: &str) -> Vec<serde_json::Value> {
    let r = w.send(get(&format!("/Items/{}", w.movie)).token(t)).await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()["MediaSources"][0]["MediaStreams"]
        .as_array()
        .unwrap()
        .clone()
}

/// PlaybackInfo with the given SubtitleProfiles; returns the MediaStreams of the first source.
async fn info_streams(w: &World, t: &str, profile: serde_json::Value) -> Vec<serde_json::Value> {
    let r = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .method(axum::http::Method::POST)
                .token(t)
                .json(serde_json::json!({"DeviceProfile": profile, "EnableDirectPlay": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["MediaSources"][0]["SupportsDirectPlay"], true);
    j["MediaSources"][0]["MediaStreams"]
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn embedded_text_track_is_embed_when_the_client_can_read_it_from_the_file() {
    let w = world();
    sidecar(&w, "Movie (2020).en.srt", SRT.as_bytes());
    let t = w.login("alice").await;
    // Embed listed (first, like the Swiftly player): the track inside the file is Embed, no URL.
    let embed = info_streams(
        &w,
        &t,
        serde_json::json!({"Name": "x", "SubtitleProfiles": [
            {"Format": "subrip", "Method": "Embed"}, {"Format": "srt", "Method": "External"},
            {"Format": "ass", "Method": "Embed"}]}),
    )
    .await;
    assert_eq!(embed[2]["DeliveryMethod"], "Embed");
    assert!(embed[2].get("DeliveryUrl").is_none_or(|u| u.is_null()));
    // The sidecar file is not in the container: it stays External.
    let ext = embed.iter().find(|s| s["IsExternal"] == true).unwrap();
    assert_eq!(ext["DeliveryMethod"], "External");
    assert!(
        ext["DeliveryUrl"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/Stream.vtt?ApiKey={t}"))
    );
    // Client that can only load files and names srt: External with a Stream.srt URL (Findroid).
    let ext_only = info_streams(
        &w,
        &t,
        serde_json::json!({"Name": "x", "SubtitleProfiles": [{"Format": "srt", "Method": "External"}]}),
    )
    .await;
    assert_eq!(ext_only[2]["DeliveryMethod"], "External");
    assert!(
        ext_only[2]["DeliveryUrl"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/Stream.srt?ApiKey={t}"))
    );
    // No SubtitleProfiles at all: unchanged (External).
    let none = info_streams(&w, &t, serde_json::json!({"Name": "x"})).await;
    assert_eq!(none[2]["DeliveryMethod"], "External");
}

#[tokio::test]
async fn sidecar_files_are_listed_like_jellyfin_and_served_as_vtt() {
    let w = world();
    sidecar(&w, "Movie (2020).en.srt", SRT.as_bytes());
    sidecar(
        &w,
        "Movie (2020).de.forced.vtt",
        b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHallo\n",
    );
    let t = w.login("alice").await;
    let list = streams(&w, &t).await;
    // Probed streams keep their index (0 video, 1 audio, 2 text track); files follow.
    let ext: Vec<_> = list.iter().filter(|s| s["IsExternal"] == true).collect();
    assert_eq!(ext.len(), 2);
    assert_eq!(ext[0]["Index"], 3);
    assert_eq!(ext[1]["Index"], 4);
    assert_eq!(
        (ext[0]["Type"].as_str(), ext[0]["Language"].as_str()),
        (Some("Subtitle"), Some("de"))
    );
    assert_eq!(ext[0]["IsForced"], true);
    assert_eq!(ext[1]["Language"], "en");
    for s in &ext {
        assert_eq!(s["DeliveryMethod"], "External");
        assert_eq!(s["IsTextSubtitleStream"], true);
        assert_eq!(s["SupportsExternalStream"], true);
        assert!(s.get("Path").is_none(), "no server path on the wire");
    }
    // The internal text track is delivered the same way.
    assert_eq!(list[2]["DeliveryMethod"], "External");
    let url = ext[1]["DeliveryUrl"].as_str().unwrap().to_owned();
    assert_eq!(
        url,
        format!(
            "/Videos/{}/{}/Subtitles/4/0/Stream.vtt",
            w.movie, w.movie_file
        )
    );
    let r = w.send(get(&url).token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "text/vtt; charset=utf-8");
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    let body = String::from_utf8(r.body).unwrap();
    assert!(body.starts_with("WEBVTT\n\n"), "{body}");
    assert!(
        body.contains("00:00:01.500 --> 00:00:03.000\nHello"),
        "{body}"
    );
    // The route without start ticks, as .vtt and as .srt, and with api_key instead of a header.
    let (item, src) = (w.movie, w.movie_file);
    let r = w
        .send(get(&format!("/Videos/{item}/{src}/Subtitles/4/Stream.srt")).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        String::from_utf8(r.body)
            .unwrap()
            .contains("00:00:01,500 --> 00:00:03,000")
    );
    let r = w
        .send(get(&format!(
            "/Videos/{item}/{src}/Subtitles/4/Stream.vtt?api_key={t}"
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn subtitle_routes_need_a_token_and_a_visible_item() {
    let w = world();
    sidecar(&w, "Movie (2020).en.srt", SRT.as_bytes());
    let t = w.login("alice").await;
    let bob = w.login("bob").await;
    let (item, src) = (w.movie, w.movie_file);
    let uri = format!("/Videos/{item}/{src}/Subtitles/3/0/Stream.vtt");
    assert_eq!(w.send(get(&uri)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        w.send(get(&format!("{uri}?api_key=0000")).token(""))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // A key in the URL never works on another method.
    let r = w
        .send(get(&format!("{uri}?api_key={t}")).method(axum::http::Method::POST))
        .await;
    assert!(matches!(
        r.status,
        StatusCode::UNAUTHORIZED | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_FOUND
    ));
    // Bob cannot see the private library: 404, never the text.
    let secret = w.secret_movie;
    let r = w
        .send(
            get(&format!(
                "/Videos/{secret}/{secret}/Subtitles/2/0/Stream.vtt"
            ))
            .token(&bob),
        )
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::NOT_FOUND, 0));
}

#[tokio::test]
async fn hostile_indices_formats_and_files_never_reach_a_path() {
    let w = world();
    let t = w.login("alice").await;
    let (item, src) = (w.movie, w.movie_file);
    // A symlink out of the library and an oversized file are not subtitles at all.
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        w.root.join("outside.mkv"),
        w.root.join("movies/Movie (2020).es.srt"),
    )
    .unwrap();
    let big = std::fs::File::create(w.root.join("movies/Movie (2020).fr.srt")).unwrap();
    big.set_len(10 * 1024 * 1024 + 1).unwrap();
    sidecar(&w, "Movie (2020).en.srt", SRT.as_bytes());
    let list = streams(&w, &t).await;
    assert_eq!(list.iter().filter(|s| s["IsExternal"] == true).count(), 1);
    for uri in [
        format!("/Videos/{item}/{src}/Subtitles/4/0/Stream.vtt"),
        format!("/Videos/{item}/{src}/Subtitles/99999/0/Stream.vtt"),
        format!("/Videos/{item}/{src}/Subtitles/0/0/Stream.vtt"),
        format!("/Videos/{item}/{src}/Subtitles/3/0/Stream.ass"),
        format!("/Videos/{item}/{src}/Subtitles/3/0/Stream.exe"),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert!(r.status.is_client_error(), "{uri}: {}", r.status);
    }
    for uri in [
        format!("/Videos/{item}/{src}/Subtitles/..%2f..%2fetc%2fpasswd/0/Stream.vtt"),
        format!("/Videos/{item}/{src}/Subtitles/-1/0/Stream.vtt"),
        format!("/Videos/{item}/..%2f..%2foutside/Subtitles/3/0/Stream.vtt"),
        format!("/Videos/{item}/{src}/Subtitles/3/0/Stream.%2e%2e%2fvtt"),
        format!("/Videos/{item}/{src}/Subtitles/3/..%2f0/Stream.vtt"),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert!(r.status.is_client_error(), "{uri}: {}", r.status);
        assert!(!String::from_utf8_lossy(&r.body).contains("root:"), "{uri}");
    }
}

fn mtime_ns(p: &std::path::Path) -> u128 {
    std::fs::metadata(p)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn have_ffmpeg() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

#[tokio::test]
async fn text_tracks_inside_the_file_are_extracted_once_and_cached() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed, test skipped");
        return;
    }
    let cache = std::env::temp_dir().join(format!("engine-subs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        cache.clone(),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(m));
    let srt = w.root.join("in.srt");
    std::fs::write(&srt, SRT).unwrap();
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
            "testsrc=duration=6:size=160x90:rate=25",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=6", "-i"])
        .arg(&srt)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:s",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-c:s",
            "srt",
        ])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let t = w.login("alice").await;
    let (item, src) = (w.movie, w.movie_file);
    let r = w
        .send(get(&format!("/Videos/{item}/{src}/Subtitles/2/0/Stream.vtt")).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let body = String::from_utf8(r.body).unwrap();
    assert!(
        body.starts_with("WEBVTT") && body.contains("Hello"),
        "{body}"
    );
    // The request itself only reads a slice; the whole-file run it starts happens on its own
    // thread (on demand, idle priority) and writes the marker.
    let folder = engine_ffmpeg::subs::cache_folder(
        &cache,
        &w.movie_file.to_string(),
        std::fs::metadata(&file).unwrap().len(),
        mtime_ns(&file),
    );
    let (stop, pause) = (
        std::sync::atomic::AtomicBool::new(false),
        std::sync::atomic::AtomicBool::new(false),
    );
    // The job shares the on-demand run (or finds its marker) and ends with the marker in place.
    engine_ffmpeg::subs::extract_file(
        std::path::Path::new("ffmpeg"),
        &file,
        &folder,
        &[2],
        &stop,
        &pause,
    )
    .unwrap();
    // Now the cached file answers: a marker text proves it is the cache, not a fresh slice.
    std::fs::write(
        folder.join("2.vtt"),
        "WEBVTT\n\n00:01.000 --> 00:02.000\nFrom cache\n\n",
    )
    .unwrap();
    let r2 = w
        .send(get(&format!("/Videos/{item}/{src}/Subtitles/2/0/Stream.vtt")).token(&t))
        .await;
    assert_eq!(r2.status, StatusCode::OK);
    assert!(String::from_utf8(r2.body).unwrap().contains("From cache"));
    assert!(r2.headers.get("x-subtitle-partial").is_none());
    // A text track that does not exist in the file is a plain 404.
    let r = w
        .send(get(&format!("/Videos/{item}/{src}/Subtitles/1/0/Stream.vtt")).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&cache);
}

#[tokio::test]
async fn a_request_for_a_track_not_extracted_yet_answers_fast_from_the_playhead() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed, test skipped");
        return;
    }
    let cache = std::env::temp_dir().join(format!("engine-subs-fast-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        cache.clone(),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(m));
    // Ten minutes, a cue every 4 s ("line at <second> s").
    let srt = w.root.join("long.srt");
    let mut text = String::new();
    let ts = |s: u32| format!("{:02}:{:02}:{:02},000", s / 3600, s % 3600 / 60, s % 60);
    for (n, s) in (2..596u32).step_by(4).enumerate() {
        text += &format!("{}\n{} --> {}\nline at {s} s\n\n", n + 1, ts(s), ts(s + 2));
    }
    std::fs::write(&srt, text).unwrap();
    let file = w.root.join("movies/Movie (2020).mkv");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=600:size=160x90:rate=2")
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=600", "-i"])
        .arg(&srt)
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264",
        ])
        .args([
            "-preset",
            "ultrafast",
            "-g",
            "20",
            "-c:a",
            "aac",
            "-c:s",
            "srt",
        ])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let t = w.login("alice").await;
    let (item, src) = (w.movie, w.movie_file);
    // Hold the file's extraction slot, as a running whole-file extraction would, so this test
    // sees the slice path (the real one would finish within the wait on a file this small).
    let folder = engine_ffmpeg::subs::cache_folder(
        &cache,
        &w.movie_file.to_string(),
        std::fs::metadata(&file).unwrap().len(),
        mtime_ns(&file),
    );
    let held = engine_ffmpeg::subs::claim(&folder).unwrap();
    // Resume at 5:00 (startPositionTicks).
    let uri = format!(
        "/Videos/{item}/{src}/Subtitles/2/{}/Stream.vtt",
        300u64 * 10_000_000
    );
    let started = std::time::Instant::now();
    let r = w.send(get(&uri).token(&t)).await;
    let took = started.elapsed();
    assert_eq!(r.status, StatusCode::OK);
    // The slice itself is fast (see engine-ffmpeg subs_fast); the rest is the wait for the full
    // track (1.5 s in all) that does not finish here.
    assert!(
        took < std::time::Duration::from_millis(2500),
        "first answer took {took:?}"
    );
    let body = String::from_utf8(r.body.clone()).unwrap();
    // Absolute times: the cue at 302 s is 05:02, nothing from the start of the film.
    assert!(
        body.contains("05:02.000 --> 05:04.000\nline at 302 s"),
        "{body}"
    );
    assert!(!body.contains("line at 2 s"), "{body}");
    assert!(
        r.headers
            .get("x-subtitle-partial")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("280-")
    );
    assert_eq!(
        r.headers.get("cache-control").unwrap().to_str().unwrap(),
        "no-store"
    );
    let end = |r: &Resp| -> u64 {
        let v = r
            .headers
            .get("x-subtitle-partial")
            .unwrap()
            .to_str()
            .unwrap();
        v.split_once('-').unwrap().1.parse().unwrap()
    };
    let first_end = end(&r);
    // A second request for the same track gets a longer slice (40 s, then 3 min, then 10 min).
    let r2 = w.send(get(&uri).token(&t)).await;
    assert!(
        end(&r2) > first_end + 60,
        "slice did not grow: {first_end} -> {}",
        end(&r2)
    );
    drop(held);
    let _ = std::fs::remove_dir_all(&cache);
}

#[tokio::test]
async fn once_the_whole_track_is_extracted_the_answer_is_full_and_cacheable() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed, test skipped");
        return;
    }
    let cache = std::env::temp_dir().join(format!("engine-subs-full-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        cache.clone(),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(m));
    let srt = w.root.join("long.srt");
    let mut text = String::new();
    let ts = |s: u32| format!("{:02}:{:02}:{:02},000", s / 3600, s % 3600 / 60, s % 60);
    for (n, s) in (2..596u32).step_by(4).enumerate() {
        text += &format!("{}\n{} --> {}\nline at {s} s\n\n", n + 1, ts(s), ts(s + 2));
    }
    std::fs::write(&srt, text).unwrap();
    let file = w.root.join("movies/Movie (2020).mkv");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=600:size=160x90:rate=2")
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=600", "-i"])
        .arg(&srt)
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264",
        ])
        .args([
            "-preset",
            "ultrafast",
            "-g",
            "20",
            "-c:a",
            "aac",
            "-c:s",
            "srt",
        ])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let t = w.login("alice").await;
    let (item, src) = (w.movie, w.movie_file);
    let uri = format!(
        "/Videos/{item}/{src}/Subtitles/2/{}/Stream.vtt",
        300u64 * 10_000_000
    );
    // The first request starts the whole-file run on its own; a client that fetches once gets the
    // full track when that finishes inside the wait, else the slice.
    let r = w.send(get(&uri).token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    let folder = engine_ffmpeg::subs::cache_folder(
        &cache,
        &w.movie_file.to_string(),
        std::fs::metadata(&file).unwrap().len(),
        mtime_ns(&file),
    );
    let t0 = std::time::Instant::now();
    while !engine_ffmpeg::subs::done_marker(&folder).exists()
        && t0.elapsed() < std::time::Duration::from_secs(20)
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(engine_ffmpeg::subs::done_marker(&folder).exists());
    let r2 = w.send(get(&uri).token(&t)).await;
    assert_eq!(r2.status, StatusCode::OK);
    assert!(r2.headers.get("x-subtitle-partial").is_none());
    assert_eq!(
        r2.headers.get("cache-control").unwrap().to_str().unwrap(),
        "private, max-age=3600"
    );
    let body = String::from_utf8(r2.body).unwrap();
    // The full track: the start of the film is in it, not only the part from the playhead.
    assert!(body.contains("line at 2 s") && body.contains("line at 594 s"));
    let _ = std::fs::remove_dir_all(&cache);
}
