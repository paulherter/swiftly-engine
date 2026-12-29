//! Offline downloads for music (MU-7): the original through `/Items/{id}/Download`, a lossy copy
//! through `/Audio/{id}/universal` that keeps tags and cover, is cached and served with
//! `Content-Length` and Range. ffmpeg-gated where bytes are made.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use crate::music::{Music, have_ffmpeg, seed, transcoding_on};
use crate::rights::set;
use axum::http::{Method, StatusCode};
use common::*;
use std::path::Path;

/// Overwrites a seeded track with a tagged one that carries an embedded cover (red 64×64 JPEG).
fn write_with_cover(path: &Path, title: &str) {
    // The picture is a file first: `-frames:v 1` on a lavfi input ends the whole encode after
    // one audio frame on ffmpeg 9 (the fixture would be 0.026 s long).
    let cover = path.with_extension("cover.jpg");
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=64x64:d=1",
        ])
        .args(["-frames:v", "1"])
        .arg(&cover)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "cover fixture");
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
        ])
        .arg("-i")
        .arg(&cover)
        .args(["-map", "0:a", "-map", "1:v", "-c:v", "copy"])
        .args(["-disposition:v", "attached_pic", "-id3v2_version", "3"])
        .args([
            "-metadata",
            &format!("title={title}"),
            "-metadata",
            "artist=Band",
        ])
        .args(["-metadata", "album=First Album", "-metadata", "track=2"])
        .arg(path)
        .status()
        .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&cover);
    assert!(ok, "fixture with cover");
}

/// `format` plus the first stream's tags folded in: Ogg keeps its Vorbis comments on the stream,
/// mp3/m4a/flac on the container, and ffprobe reports each where it lives.
fn probe(bytes: &[u8], ext: &str) -> (serde_json::Value, serde_json::Value) {
    let p = std::env::temp_dir().join(format!(
        "engine-musicdl-{}-{}.{ext}",
        std::process::id(),
        bytes.len()
    ));
    std::fs::write(&p, bytes).unwrap();
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(&p)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&p);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let mut format = v["format"].clone();
    if let Some(stream_tags) = v["streams"][0]["tags"].as_object() {
        let tags = format["tags"].as_object().cloned().unwrap_or_default();
        let mut merged = tags;
        for (k, val) in stream_tags {
            merged.entry(k.clone()).or_insert_with(|| val.clone());
        }
        format["tags"] = serde_json::Value::Object(merged);
    }
    (format, v["streams"].clone())
}

fn tag<'a>(format: &'a serde_json::Value, key: &str) -> &'a str {
    format["tags"][key]
        .as_str()
        .or_else(|| format["tags"][key.to_ascii_uppercase()].as_str())
        .unwrap_or("")
}

fn transcoding_world() -> (World, Music, std::path::PathBuf) {
    use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
    let root = std::env::temp_dir().join(format!(
        "engine-music-dl-{}-{}",
        std::process::id(),
        rand_suffix()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let mgr = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let cache = root.join("cache");
    let w = world_with(move |c| c.with_transcoder(mgr));
    transcoding_on(&w);
    let m = seed(&w);
    (w, m, cache)
}

fn rand_suffix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64)
}

/// The original file: bytes equal the file, Range works, an attachment name, a size.
#[tokio::test]
async fn original_download_is_the_file_with_range_name_and_length() {
    let w = world();
    let m = seed(&w);
    let t = w.login("alice").await;
    let r = w
        .send(get(&format!("/Items/{}/Download", m.t_flac)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, m.flac_bytes);
    assert_eq!(
        r.headers["content-length"].to_str().unwrap(),
        m.flac_bytes.len().to_string()
    );
    assert_eq!(r.headers["accept-ranges"], "bytes");
    assert!(r.headers.contains_key("etag"));
    let cd = r.headers["content-disposition"].to_str().unwrap();
    assert!(
        cd.starts_with("attachment;") && cd.contains("01 Song One.flac"),
        "{cd}"
    );
    // Resume: a Range from the middle to the end.
    let from = m.flac_bytes.len() - 100;
    let part = w
        .send(
            get(&format!("/Items/{}/Download", m.t_flac))
                .header("range", &format!("bytes={from}-"))
                .token(&t),
        )
        .await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.body, m.flac_bytes[from..]);
    assert_eq!(part.headers["content-length"], "100");
    assert_eq!(
        part.headers["content-range"].to_str().unwrap(),
        format!(
            "bytes {from}-{}/{}",
            m.flac_bytes.len() - 1,
            m.flac_bytes.len()
        )
    );
    // Without the download right: 403, also for the Range request (bob sees the music library).
    set(&w, w.bob, |p| {
        p.enable_content_downloading = false;
        p.enabled_folders.push(m.lib);
    });
    let bob = w.login("bob").await;
    let r = w
        .send(get(&format!("/Items/{}/Download", m.t_flac)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(
            get(&format!("/Items/{}/Download", m.t_flac))
                .header("range", "bytes=0-9")
                .token(&bob),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // The item says so too (JF-2).
    let dto = w
        .send(get(&format!("/Users/{}/Items/{}", w.alice, m.t_flac)).token(&t))
        .await
        .json();
    assert_eq!(dto["CanDownload"], true);
}

/// The lossy copy: tags and cover survive, the duration matches, the second request is a plain
/// file answer (206, `Content-Length`, `ETag`), the copy sits in the cache under the optimized dir.
#[tokio::test]
async fn transcoded_copy_keeps_tags_and_cover_and_resumes() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m, cache) = transcoding_world();
    write_with_cover(
        &w.root.join("music/Band/First Album/02 Song Two.mp3"),
        "Song Two",
    );
    let t = w.login("alice").await;
    let q = "Container=m4a,aac&AudioCodec=aac&MaxStreamingBitrate=256000&TranscodingContainer=m4a&TranscodingProtocol=http";
    let r = w
        .send(get(&format!("/Audio/{}/universal?{q}", m.t_mp3)).token(&t))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.headers["content-type"], "audio/mp4");
    assert!(!r.body.is_empty());
    let (f, streams) = probe(&r.body, "m4a");
    assert_eq!(tag(&f, "title"), "Song Two", "{f}");
    assert_eq!(tag(&f, "artist"), "Band");
    assert_eq!(tag(&f, "album"), "First Album");
    let dur: f64 = f["duration"].as_str().unwrap().parse().unwrap();
    assert!((dur - 2.0).abs() < 0.5, "duration {dur}");
    let pics = streams
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["disposition"]["attached_pic"] == 1)
        .count();
    assert_eq!(pics, 1, "{streams}");
    let audio = streams
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .unwrap();
    assert_eq!(audio["codec_name"], "aac");
    // The copy is in the cache, under the optimized versions' folder.
    let copies = engine_core::audio_copy::stored_copies(&cache);
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert!(copies[0].path.ends_with("aac-256.m4a"), "{copies:?}");
    assert_eq!(copies[0].bytes as usize, r.body.len());
    // Second request: a file answer with Range, Content-Length and ETag; same bytes.
    let part = w
        .send(
            get(&format!("/Audio/{}/universal?{q}", m.t_mp3))
                .header("range", "bytes=0-9")
                .token(&t),
        )
        .await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.headers["content-length"], "10");
    assert_eq!(part.body, r.body[..10]);
    assert!(
        part.headers["content-range"]
            .to_str()
            .unwrap()
            .starts_with("bytes 0-9/")
    );
    assert!(part.headers.contains_key("etag"));
    assert_eq!(
        part.headers["cache-control"],
        "public, max-age=0, must-revalidate"
    );
    let full = w
        .send(get(&format!("/Audio/{}/universal?{q}", m.t_mp3)).token(&t))
        .await;
    assert_eq!(
        full.headers["content-length"].to_str().unwrap(),
        r.body.len().to_string()
    );
    assert_eq!(full.body, r.body);
    // HEAD names the type and ranges, starts nothing.
    let head = w
        .send(
            get(&format!("/Audio/{}/universal?{q}", m.t_mp3))
                .method(Method::HEAD)
                .token(&t),
        )
        .await;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(head.headers["content-type"], "audio/mp4");
    // Another rate is another copy; mp3 keeps ID3 tags and the picture too.
    let r3 = w
        .send(
            get(&format!(
                "/Audio/{}/universal?Container=mp3&AudioCodec=mp3&MaxStreamingBitrate=128000",
                m.t_flac
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r3.status, StatusCode::OK);
    assert_eq!(r3.headers["content-type"], "audio/mpeg");
    let (f3, _) = probe(&r3.body, "mp3");
    assert_eq!(tag(&f3, "title"), "Song One");
    assert_eq!(engine_core::audio_copy::stored_copies(&cache).len(), 2);
    // Opus: tags kept, the cover only when this ffmpeg can write it into ogg (degrades, never fails).
    let r4 = w
        .send(
            get(&format!(
                "/Audio/{}/universal?Container=opus&AudioCodec=opus&MaxStreamingBitrate=96000",
                m.t_mp3
            ))
            .token(&t),
        )
        .await;
    assert_eq!(
        r4.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r4.body)
    );
    let (f4, _) = probe(&r4.body, "opus");
    assert_eq!(tag(&f4, "title"), "Song Two", "{f4}");
    // A seek into a transcode is a live stream, not a copy: nothing new in the cache.
    let seek = w
        .send(
            get(&format!(
                "/Audio/{}/universal?Container=mp3&AudioCodec=mp3&StartTimeTicks=5000000",
                m.t_flac
            ))
            .token(&t),
        )
        .await;
    assert_eq!(seek.status, StatusCode::OK);
    assert!(!seek.headers.contains_key("content-length"));
    assert_eq!(engine_core::audio_copy::stored_copies(&cache).len(), 3);
}

/// Without the transcode right the lossy copy is refused (403) while the original still comes.
#[tokio::test]
async fn transcoded_copy_needs_the_transcode_right() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m, _cache) = transcoding_world();
    let t = w.login("alice").await;
    let r = w
        .send(
            get(&format!(
                "/Audio/{}/universal?Container=mp3&AudioCodec=mp3",
                m.t_flac
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    set(&w, w.bob, |p| {
        p.enable_transcoding = false;
        p.enabled_folders.push(m.lib);
    });
    let no_tc = w.login("bob").await;
    let r = w
        .send(
            get(&format!(
                "/Audio/{}/universal?Container=mp3&AudioCodec=mp3",
                m.t_flac
            ))
            .token(&no_tc),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&format!("/Audio/{}/universal?static=true", m.t_flac)).token(&no_tc))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, m.flac_bytes);
}

/// A cue sheet track is a slice of its album file: `Download`, `File` and a static stream answer
/// the slice (a FLAC of its length), not the whole file.
#[tokio::test]
async fn cue_track_download_and_static_stream_are_the_slice() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m, _cache) = transcoding_world();
    // The fixture is 1 s long: the track is the 400 ms from 200 ms on.
    engine_domain::ItemRepo::set_cue_track(
        &w.repos,
        m.t_flac,
        Some(engine_domain::CueSlice {
            anchor: m.t_flac,
            offset_ms: 200,
            duration_ms: Some(400),
        }),
    )
    .unwrap();
    let t = w.login("alice").await;
    for uri in [
        format!("/Items/{}/Download", m.t_flac),
        format!("/Items/{}/File", m.t_flac),
        format!("/Audio/{}/stream?static=true", m.t_flac),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert_ne!(r.body, m.flac_bytes, "{uri}: the whole file came back");
        let secs = decoded_secs(&r.body);
        assert!((secs - 0.4).abs() < 0.1, "{uri}: slice runs {secs} s");
        if uri.ends_with("Download") {
            let d = r.headers[axum::http::header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap();
            assert!(
                d.starts_with("attachment") && d.contains("Song One.flac"),
                "{d}"
            );
        }
    }
}

/// Sound is converted also while video conversion is off. With the server switch off a person with the right gets
/// the copy and the slice of a cue track; without the right a copy is refused and a cue track
/// answers the German error on every route (no ffmpeg runs).
#[tokio::test]
async fn switch_off_copies_and_cue_tracks_ask_only_for_the_right() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m, cache) = transcoding_world();
    engine_domain::SettingRepo::set(&w.repos, "transcoding.enabled", serde_json::json!(false), 2)
        .unwrap();
    let t = w.login("alice").await;
    set(&w, w.bob, |p| {
        p.enable_transcoding = false;
        p.enabled_folders.push(m.lib);
    });
    let bob = w.login("bob").await;
    let copy = format!("/Audio/{}/universal?Container=mp3&AudioCodec=mp3", m.t_flac);
    // Without the right: refused, nothing lands in the cache, the original plays.
    let r = w.send(get(&copy).token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(get(&format!("/Audio/{}/universal?static=true", m.t_flac)).token(&bob))
        .await;
    assert_eq!(r.body, m.flac_bytes);
    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |d| {
            d.flatten()
                .map(|e| {
                    if e.path().is_dir() {
                        files(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
        })
    }
    assert_eq!(files(&cache), 0, "a copy was made");
    let r = w.send(get(&copy).token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "audio/mpeg");
    assert_eq!(files(&cache), 1, "the copy is kept");
    engine_domain::ItemRepo::set_cue_track(
        &w.repos,
        m.t_flac,
        Some(engine_domain::CueSlice {
            anchor: m.t_flac,
            offset_ms: 200,
            duration_ms: Some(400),
        }),
    )
    .unwrap();
    for uri in [
        format!("/Items/{}/Download", m.t_flac),
        format!("/Items/{}/File", m.t_flac),
        format!("/Audio/{}/stream?static=true", m.t_flac),
        format!("/Audio/{}/universal?static=true", m.t_flac),
        format!("/Audio/{}/universal?Container=mp3&AudioCodec=mp3", m.t_flac),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert_ne!(r.body, m.flac_bytes, "{uri}: the whole file came back");
        let r = w.send(get(&uri).token(&bob)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{uri}");
        assert!(
            String::from_utf8_lossy(&r.body).contains("Cue-Alben brauchen die Umwandlung"),
            "{uri}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
    // The same with the switch on.
    engine_domain::SettingRepo::set(&w.repos, "transcoding.enabled", serde_json::json!(true), 3)
        .unwrap();
    let r = w
        .send(get(&format!("/Items/{}/Download", m.t_flac)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

/// The length of the audio in `bytes` (a piped FLAC has no length in its header): decoded to
/// 8 kHz mono 16-bit, 16000 bytes a second.
fn decoded_secs(bytes: &[u8]) -> f64 {
    let p = std::env::temp_dir().join(format!(
        "engine-cuedl-{}-{}.flac",
        std::process::id(),
        bytes.len()
    ));
    std::fs::write(&p, bytes).unwrap();
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&p)
        .args(["-f", "s16le", "-ac", "1", "-ar", "8000", "-"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&p);
    out.stdout.len() as f64 / 16_000.0
}
