//! The sound an app gets is the sound it asked for: the audio entries of a `DeviceProfile` decide how
//! a song plays, `Audio/{id}/universal` and `stream.{ext}` read their query like Jellyfin, and a copy
//! that is read while it is written is a whole file. Expected answers were read from Jellyfin 10.11.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::Id;
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
use serde_json::{Value, json};

use crate::common::*;
use crate::music::{Music, have_ffmpeg, seed, transcoding_on};

fn converting_world(tag: &str, ffmpeg: &std::path::Path) -> (World, Music) {
    converting_world_with(tag, ffmpeg, |c| c)
}

fn converting_world_with(
    tag: &str,
    ffmpeg: &std::path::Path,
    more: impl FnOnce(engine_core::Core) -> engine_core::Core,
) -> (World, Music) {
    let root = std::env::temp_dir().join(format!("engine-soundp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let mgr = TranscodeManager::new(
        ffmpeg.to_path_buf(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| more(c.with_transcoder(mgr)));
    transcoding_on(&w);
    let m = seed(&w);
    (w, m)
}

async fn info(w: &World, t: &str, id: Id, profile: Value) -> Value {
    w.send(
        get(&format!("/Items/{id}/PlaybackInfo"))
            .method(Method::POST)
            .token(t)
            .json(json!({ "DeviceProfile": profile })),
    )
    .await
    .json()
}

fn probe(bytes: &[u8], name: &str) -> Value {
    let p = std::env::temp_dir().join(format!("engine-soundp-{}-{name}", std::process::id()));
    std::fs::write(&p, bytes).unwrap();
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_streams",
            "-show_format",
            "-of",
            "json",
        ])
        .arg(&p)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&p);
    serde_json::from_slice(&out.stdout).unwrap_or_default()
}

fn audio(v: &Value) -> Value {
    v["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["codec_type"] == "audio")
        .cloned()
        .unwrap_or_default()
}

/// Films and songs in one profile, as every real app sends it.
fn app(direct: &[Value], trans: Value) -> Value {
    let mut d = vec![
        json!({"Container": "mp4", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac"}),
    ];
    d.extend(direct.iter().cloned());
    json!({
        "MaxStreamingBitrate": 140_000_000,
        "MusicStreamingTranscodingBitrate": 320_000,
        "DirectPlayProfiles": d,
        "TranscodingProfiles": [
            {"Container": "mp4", "Type": "Video", "Protocol": "hls", "VideoCodec": "h264", "AudioCodec": "aac"},
            trans,
        ],
    })
}

fn mp3_http() -> Value {
    json!({"Container": "mp3", "Type": "Audio", "Protocol": "http", "AudioCodec": "mp3", "MaxAudioChannels": "2"})
}

#[tokio::test]
async fn a_song_the_app_plays_is_offered_as_it_is() {
    let (w, m) = converting_world("direct", std::path::Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let p = app(
        &[
            json!({"Container": "flac", "Type": "Audio"}),
            json!({"Container": "m4a", "Type": "Audio", "AudioCodec": "aac"}),
        ],
        mp3_http(),
    );
    for id in [m.t_flac, m.t_m4a] {
        let r = info(&w, &t, id, p.clone()).await;
        let s = &r["MediaSources"][0];
        assert_eq!(s["SupportsDirectPlay"], true, "{s}");
        assert!(s.get("TranscodingUrl").is_none(), "{s}");
    }
}

#[tokio::test]
async fn a_song_the_app_cannot_play_comes_as_its_profile_says() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = converting_world("trans", std::path::Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let only_mp3 = json!({"Container": "mp3", "Type": "Audio"});
    let r = info(
        &w,
        &t,
        m.t_flac,
        app(std::slice::from_ref(&only_mp3), mp3_http()),
    )
    .await;
    let s = &r["MediaSources"][0];
    assert_eq!(s["SupportsDirectPlay"], false, "{s}");
    assert_eq!(s["TranscodingSubProtocol"], "http", "{s}");
    assert_eq!(s["TranscodingContainer"], "mp3", "{s}");
    let url = s["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(
        url.contains("stream.mp3?") && url.contains("AudioBitrate=320000"),
        "{url}"
    );
    let r = w.send(get(&url)).await;
    assert_eq!(r.status, StatusCode::OK, "{url}");
    let a = audio(&probe(&r.body, "a.mp3"));
    assert_eq!(a["codec_name"], "mp3", "{a}");
    assert_eq!(a["bit_rate"], "320000", "{a}");
    // The first entry of the profile counts: here a playlist.
    let hls = json!({"Container": "mp4", "Type": "Audio", "Protocol": "hls", "AudioCodec": "aac", "MaxAudioChannels": "2"});
    let r = info(&w, &t, m.t_flac, app(&[only_mp3], hls)).await;
    let s = &r["MediaSources"][0];
    assert_eq!(s["TranscodingSubProtocol"], "hls", "{s}");
    let url = s["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with(&format!("/audio/{}/master.m3u8?", m.t_flac)),
        "{url}"
    );
    let r = w.send(get(&url)).await;
    assert_eq!(r.status, StatusCode::OK, "{url}");
}

/// The limit of the app counts for songs too, and so do the `Audio` conditions of its profile.
#[tokio::test]
async fn limits_of_the_profile_hold_for_songs() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = converting_world("limit", std::path::Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let all = [
        json!({"Container": "flac", "Type": "Audio"}),
        json!({"Container": "mp3", "Type": "Audio"}),
    ];
    // The file has 128 kbit/s, the line 96: the same codec at the lower rate.
    let mut p = app(&all, mp3_http());
    p["MaxStreamingBitrate"] = json!(96_000);
    let r = info(&w, &t, m.t_mp3, p).await;
    let s = &r["MediaSources"][0];
    assert_eq!(s["SupportsDirectPlay"], false, "{s}");
    let url = s["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(url.contains("ContainerBitrateExceedsLimit"), "{url}");
    let a = audio(&probe(&w.send(get(&url)).await.body, "b.mp3"));
    assert_eq!(a["bit_rate"], "96000", "{a}");
    // One channel only: a stereo song is mixed down, even into its own codec.
    let mut p = app(&all, mp3_http());
    p["TranscodingProfiles"][1]["MaxAudioChannels"] = json!("1");
    p["CodecProfiles"] = json!([{"Type": "Audio", "Conditions": [
        {"Condition": "LessThanEqual", "Property": "AudioChannels", "Value": "1", "IsRequired": false}]}]);
    let r = info(&w, &t, m.t_mp3, p).await;
    let s = &r["MediaSources"][0];
    assert_eq!(s["SupportsDirectPlay"], false, "{s}");
    let url = s["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(url.contains("AudioChannelsNotSupported"), "{url}");
    let a = audio(&probe(&w.send(get(&url)).await.body, "c.mp3"));
    assert_eq!(a["channels"], 1, "{a}");
}

/// Without the right to convert the answer is no stream at all, not one the app cannot play.
#[tokio::test]
async fn a_song_that_may_not_be_converted_says_so() {
    let (w, m) = converting_world("right", std::path::Path::new("ffmpeg"));
    crate::rights::set(&w, w.bob, |p| {
        p.enable_transcoding = false;
        p.enabled_folders.push(m.lib);
    });
    let t = w.login("bob").await;
    let p = app(&[json!({"Container": "mp3", "Type": "Audio"})], mp3_http());
    let r = info(&w, &t, m.t_flac, p).await;
    assert_eq!(r["ErrorCode"], "NotAllowed", "{r}");
}

/// `Container` says what the app plays, `AudioCodec` what it wants otherwise (Jellyfin web and Finamp).
#[tokio::test]
async fn the_target_codec_does_not_forbid_the_original() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = converting_world("univ", std::path::Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let web = "Container=opus,webm|opus,ts|mp3,mp3,aac,m4a|aac,m4b|aac,flac,webma,webm|webma,wav,ogg&TranscodingContainer=mp4&TranscodingProtocol=hls&AudioCodec=aac&MaxStreamingBitrate=140000000";
    for (id, mime) in [
        (m.t_flac, "audio/flac"),
        (m.t_mp3, "audio/mpeg"),
        (m.t_m4a, "audio/mp4"),
    ] {
        let r = w
            .send(get(&format!("/Audio/{id}/universal?{web}").replace('|', "%7C")).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.headers["content-type"], mime);
        assert!(r.headers.contains_key("content-length"), "{mime}");
    }
}

#[tokio::test]
async fn a_song_comes_at_the_rate_and_with_the_channels_asked_for() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = converting_world("rate", std::path::Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let id = m.t_flac;
    for (uri, codec, rate, ch) in [
        // The extension names the format when nothing else does.
        ("stream.mp3", "mp3", None, None),
        (
            "stream.mp3?AudioCodec=mp3&AudioBitRate=256000",
            "mp3",
            Some("256000"),
            None,
        ),
        (
            "universal?Container=mp3&AudioCodec=mp3&AudioBitRate=96000&MaxStreamingBitrate=320000",
            "mp3",
            Some("96000"),
            None,
        ),
        (
            "universal?Container=mp3&AudioCodec=mp3&TranscodingAudioChannels=1",
            "mp3",
            None,
            Some(1),
        ),
        // A place inside the song is a live conversion: the same rules.
        (
            "universal?Container=mp3&AudioCodec=mp3&TranscodingAudioChannels=1&StartTimeTicks=1000000",
            "mp3",
            None,
            Some(1),
        ),
        // An AAC copy has a length and a rate every player knows.
        (
            "universal?Container=m4a&AudioCodec=aac&AudioBitRate=96000&TranscodingContainer=m4a",
            "aac",
            None,
            Some(1),
        ),
        // More channels than the song has are not made up.
        (
            "universal?Container=opus&AudioCodec=opus&TranscodingAudioChannels=6",
            "opus",
            None,
            Some(1),
        ),
    ] {
        let r = w.send(get(&format!("/Audio/{id}/{uri}")).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        let a = audio(&probe(&r.body, "d.bin"));
        assert_eq!(a["codec_name"], codec, "{uri}: {a}");
        if let Some(rate) = rate {
            assert_eq!(a["bit_rate"], rate, "{uri}: {a}");
        }
        if let Some(ch) = ch {
            assert_eq!(a["channels"], ch, "{uri}: {a}");
        }
    }
}

/// The length in seconds of what really decodes.
fn decoded_secs(bytes: &[u8], name: &str) -> f64 {
    let p = std::env::temp_dir().join(format!("engine-soundp-{}-{name}", std::process::id()));
    std::fs::write(&p, bytes).unwrap();
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&p)
        .args(["-map", "0:a", "-ac", "1", "-ar", "8000", "-f", "s16le", "-"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&p);
    out.stdout.len() as f64 / 16_000.0
}

/// A conversion that takes longer than the 20 s a request waits: the app reads the file while it
/// grows, and what it gets is a whole m4a. The next request gets the finished one.
#[tokio::test]
async fn an_m4a_read_while_it_is_made_is_a_whole_file() {
    use std::os::unix::fs::PermissionsExt;
    if !have_ffmpeg() {
        return;
    }
    // The encode runs in real time, everything else at full speed (`-readrate` does nothing for a
    // song with a cover in ffmpeg 9.1).
    let slow = std::env::temp_dir().join(format!("engine-soundp-slow-{}.sh", std::process::id()));
    std::fs::write(
        &slow,
        r#"#!/bin/sh
for a; do
    shift
    case "$a" in aformat=*) a="arealtime,$a" ;; esac
    set -- "$@" "$a"
done
exec ffmpeg "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (w, m) = converting_world("grow", &slow);
    // Step by step: a picture made in the same run can end the sound early.
    let song = w.root.join("music/Band/First Album/01 Song One.flac");
    let (tone, cover) = (w.root.join("tone.flac"), w.root.join("cover.jpg"));
    let run = |args: &[&str], out: &std::path::Path| {
        let ok = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args(args)
            .arg(out)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "fixture {out:?}");
    };
    run(
        &["-f", "lavfi", "-i", "sine=frequency=440:duration=24"],
        &tone,
    );
    let red = "color=c=red:s=64x64:d=1";
    run(&["-f", "lavfi", "-i", red, "-frames:v", "1"], &cover);
    let (tone, cover) = (tone.to_str().unwrap(), cover.to_str().unwrap());
    run(
        &[
            "-i",
            tone,
            "-i",
            cover,
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c",
            "copy",
            "-disposition:v",
            "attached_pic",
            "-metadata",
            "title=Long",
        ],
        &song,
    );
    let secs = decoded_secs(&std::fs::read(&song).unwrap(), "song.flac");
    assert!((secs - 24.0).abs() < 0.1, "the fixture runs {secs} s");
    let t = w.login("alice").await;
    let uri = format!(
        "/Audio/{}/universal?Container=m4a&AudioCodec=aac&MaxStreamingBitrate=128000&TranscodingContainer=m4a",
        m.t_flac
    );
    let started = std::time::Instant::now();
    let grown = w.send(get(&uri).token(&t)).await;
    assert_eq!(grown.status, StatusCode::OK);
    assert!(
        !grown.headers.contains_key("content-length"),
        "finished after {:?}, before the request gave up waiting: {:?}, {} s",
        started.elapsed(),
        grown.headers,
        decoded_secs(&grown.body, "early.m4a")
    );
    assert_eq!(grown.headers["content-type"], "audio/mp4");
    let secs = decoded_secs(&grown.body, "grown.m4a");
    assert!((secs - 24.0).abs() < 0.1, "the grown file runs {secs} s");
    // Finished: a length, seekable from the first bytes, with the cover and the title.
    let done = w.send(get(&uri).token(&t)).await;
    assert!(done.headers.contains_key("content-length"));
    let secs = decoded_secs(&done.body, "done.m4a");
    assert!((secs - 24.0).abs() < 0.1, "the finished file runs {secs} s");
    let at = |tag: &[u8]| done.body.windows(4).position(|x| x == tag);
    assert!(at(b"moov") < at(b"mdat"), "the index comes first");
    assert_eq!(at(b"moof"), None, "one plain file");
    let v = probe(&done.body, "done2.m4a");
    // To the sample: a rest of the last AAC frame would be a gap before the next song. Read from the
    // file, not counted after decoding: ffmpeg before 9 plays that rest although the file ends before it.
    let secs: f64 = audio(&v)["duration"].as_str().unwrap().parse().unwrap();
    assert!(
        (secs - 24.0).abs() < 0.002,
        "the finished file says {secs} s"
    );
    assert_eq!(v["format"]["tags"]["title"], "Long", "{v}");
    let pics = v["streams"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["disposition"]["attached_pic"] == 1)
        .count();
    assert_eq!(pics, 1, "{v}");
    // What grew has sound only: an empty picture track confuses players.
    let v = probe(&grown.body, "grown2.m4a");
    assert_eq!(v["streams"].as_array().unwrap().len(), 1, "{v}");
    let _ = std::fs::remove_file(slow);
}

/// The FLAC song of the world as `secs` seconds of noise, with its length in the database.
fn noise(w: &World, m: &Music, secs: u32) {
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("anoisesrc=d={secs}:r=44100:a=0.3"))
        .args(["-ac", "2"])
        .arg(w.root.join("music/Band/First Album/01 Song One.flac"))
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "fixture");
    lasts(w, m, secs);
}

/// The database says that the FLAC song runs `secs` seconds.
fn lasts(w: &World, m: &Music, secs: u32) {
    use engine_domain::{FileRepo, ItemRepo};
    let row = ItemRepo::by_id(&w.repos, m.t_flac).unwrap().unwrap();
    let mut info = FileRepo::media_info(&w.repos, row.files[0].id)
        .unwrap()
        .unwrap();
    info.duration_ms = Some(i64::from(secs) * 1000);
    FileRepo::set_probe(&w.repos, row.files[0].id, info).unwrap();
}

/// The answer with its body unread.
async fn opened(w: &World, token: &str, uri: &str) -> axum::response::Response {
    opened_with(w, token, uri, &[]).await
}

async fn opened_with(
    w: &World,
    token: &str,
    uri: &str,
    more: &[(&str, &str)],
) -> axum::response::Response {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder()
        .uri(uri)
        .header("x-emby-token", token)
        .header("authorization", &get(uri).headers[0].1);
    for (k, v) in more {
        req = req.header(*k, *v);
    }
    let req = req.body(axum::body::Body::empty()).unwrap();
    w.app.clone().oneshot(req).await.unwrap()
}

/// A conversion that stops when 48 KiB of the growing file are there and goes on when the test says
/// so, on a clock that always reads 0.6 s: how fast the machine is does not matter.
struct Gate {
    ff: std::path::PathBuf,
    dir: std::path::PathBuf,
    /// How often the program looked at the clock of the conversion.
    looks: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl Gate {
    fn new(tag: &str) -> Gate {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("engine-gate-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ff = dir.join("ffmpeg.sh");
        // An m4a grows in the first of the two files that `tee` writes, every other copy in the last word.
        let body = r#"#!/bin/sh
part=
for a; do
    shift
    case "$a" in
    *flush_packets=1\]*)
        part="${a#*flush_packets=1\]}"
        part="$PWD/${part%%\|*}"
        a="${a%%flush_packets=1\]*}flush_packets=1]DIR/all|${a#*\|}"
        ;;
    file:*.part)
        part="${a#file:}"
        a="file:DIR/all"
        ;;
    esac
    set -- "$@" "$a"
done
[ -n "$part" ] || exec ffmpeg "$@"
ffmpeg "$@" || exit 1
head -c 49152 "DIR/all" >"$part"
printf %s "$part" >"DIR/held.new"
mv "DIR/held.new" "DIR/held"
until [ -e "DIR/go" ]; do sleep 0.02; done
tail -c +49153 "DIR/all" >>"$part"
"#;
        std::fs::write(&ff, body.replace("DIR", dir.to_str().unwrap())).unwrap();
        std::fs::set_permissions(&ff, std::fs::Permissions::from_mode(0o755)).unwrap();
        Gate {
            ff,
            dir,
            looks: std::sync::Arc::default(),
        }
    }

    fn world(&self, tag: &str) -> (World, Music) {
        let looks = std::sync::Arc::clone(&self.looks);
        converting_world_with(tag, &self.ff, |c| {
            c.with_copy_clock(Box::new(move |_| {
                looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::time::Duration::from_millis(600)
            }))
        })
    }

    fn open(&self) {
        std::fs::write(self.dir.join("go"), "").unwrap();
    }

    /// For the next conversion.
    fn shut(&self) {
        for f in ["go", "held"] {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
    }

    /// Waits until the program gave up the conversion that stands still, for want of a listener.
    fn given_up(&self) {
        let part = std::fs::read_to_string(self.dir.join("held")).unwrap();
        while std::path::Path::new(&part).exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.shut();
    }

    /// The answer the program gives while the conversion stands still, `None` when it looked at
    /// what is there and waits. To send the growing file it looks twice, so a third look is a no.
    async fn while_held<F: Future + Unpin>(&self, req: &mut F) -> Option<F::Output> {
        use std::task::Poll;
        let mut before = None;
        let mut nap = std::time::Duration::from_millis(2);
        loop {
            let now =
                std::future::poll_fn(|cx| Poll::Ready(std::pin::Pin::new(&mut *req).poll(cx)));
            if let Poll::Ready(answer) = now.await {
                return Some(answer);
            }
            tokio::task::yield_now().await;
            std::thread::sleep(nap);
            if !self.dir.join("held").exists() {
                continue;
            }
            let looks = self.looks.load(std::sync::atomic::Ordering::SeqCst);
            if looks >= *before.get_or_insert(looks) + 3 {
                return None;
            }
            // The next look of the program is due. Longer naps: a slow machine gets few steps too.
            tokio::time::advance(std::time::Duration::from_millis(100)).await;
            nap *= 2;
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A long conversion is heard as soon as there is something to play, also by a second listener who
/// joins it, and is whole in the end; one that is nearly done comes as a file with its length.
/// The time stands still: only the test lets it and the conversions go on.
#[tokio::test(start_paused = true)]
async fn a_long_conversion_starts_at_once_and_a_short_one_comes_whole() {
    use http_body_util::BodyExt;
    if !have_ffmpeg() {
        return;
    }
    let gate = Gate::new("pace");
    let (w, m) = gate.world("pace");
    noise(&w, &m, 48);
    let t = w.login("alice").await;
    let uri = |kbps: u32| {
        format!(
            "/Audio/{}/universal?Container=m4a&AudioCodec=aac&MaxStreamingBitrate={kbps}000&TranscodingContainer=m4a",
            m.t_flac
        )
    };
    // 48 of 768 KB in 0.6 s: the rest takes long.
    let long = uri(128);
    let mut r = gate
        .while_held(&mut Box::pin(opened(&w, &t, &long)))
        .await
        .expect("a long conversion is not waited for");
    assert!(!r.headers().contains_key("content-length"));
    assert_eq!(r.headers()["accept-ranges"], "none");
    let start = r.body_mut().frame().await.unwrap().unwrap();
    let mut whole = start.into_data().unwrap().to_vec();
    let joined = gate
        .while_held(&mut Box::pin(opened(&w, &t, &long)))
        .await
        .expect("nor by the second listener");
    assert!(!joined.headers().contains_key("content-length"));
    gate.open();
    whole.extend(r.into_body().collect().await.unwrap().to_bytes());
    let joined = joined.into_body().collect().await.unwrap().to_bytes();
    for (name, bytes) in [("first", &whole[..]), ("joined", &joined[..])] {
        let secs = decoded_secs(bytes, &format!("{name}.m4a"));
        assert!((secs - 48.0).abs() < 0.1, "{name}: {secs} s");
    }
    // Now it is there: a part of it, as a player asks for that seeks.
    let done = w
        .send(get(&long).header("range", "bytes=1000-1999").token(&t))
        .await;
    assert_eq!(done.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(done.body.len(), 1000);
    // 48 of 96 KB in 0.6 s: worth the wait.
    noise(&w, &m, 8);
    gate.shut();
    let short = uri(96);
    let mut req = Box::pin(opened(&w, &t, &short));
    let early = gate.while_held(&mut req).await;
    assert!(early.is_none(), "{:?}", early.unwrap().headers());
    gate.open();
    let r = req.await;
    assert!(
        r.headers().contains_key("content-length"),
        "{:?}",
        r.headers()
    );
    let bytes = r.into_body().collect().await.unwrap().to_bytes();
    let secs = decoded_secs(&bytes, "short.m4a");
    assert!((secs - 8.0).abs() < 0.1, "{secs} s");
    // A part of a song that is not made yet waits for the finished file.
    gate.shut();
    let mut req = Box::pin(w.send(get(&uri(64)).header("range", "bytes=100-199").token(&t)));
    let early = gate.while_held(&mut req).await;
    assert!(early.is_none(), "{:?}", early.unwrap().status);
    gate.open();
    assert_eq!(req.await.status, StatusCode::PARTIAL_CONTENT);
}

/// ffmpeg dies in the middle: the answer breaks off, it does not end like a whole song.
#[tokio::test]
async fn a_conversion_that_fails_on_the_way_is_no_whole_song() {
    use http_body_util::BodyExt;
    use std::os::unix::fs::PermissionsExt;
    let ff = std::env::temp_dir().join(format!("engine-soundp-dies-{}.sh", std::process::id()));
    std::fs::write(
        &ff,
        "#!/bin/sh\nfor o; do :; done\nhead -c 200000 /dev/zero >\"${o#file:}\"\nsleep 2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&ff, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (w, m) = converting_world("dies", &ff);
    lasts(&w, &m, 3600);
    let t = w.login("alice").await;
    let uri = format!("/Audio/{}/universal?Container=mp3&AudioCodec=mp3", m.t_flac);
    let r = opened(&w, &t, &uri).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert!(r.into_body().collect().await.is_err());
    let _ = std::fs::remove_file(ff);
}

/// The playlist of a song says what the song weighs, not what a film would: an app that picks by the
/// line takes it on a slow one too.
#[tokio::test]
async fn a_song_playlist_names_the_weight_of_the_song() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = converting_world("weight", std::path::Path::new("ffmpeg"));
    let t = w.login("alice").await;
    for (id, q, kbps) in [
        (m.t_flac, "AudioCodec=aac&AudioBitrate=96000", 96..=115),
        (m.t_flac, "AudioCodec=aac&AudioBitrate=256000", 128..=300),
        (
            m.t_flac,
            "AudioCodec=aac&MaxStreamingBitrate=128000",
            128..=150,
        ),
        // The file as it is: 128 kbit/s by the database.
        (m.t_m4a, "AudioCodec=copy", 128..=150),
    ] {
        let r = w
            .send(
                get(&format!(
                    "/Audio/{id}/universal?Container=ogg&TranscodingProtocol=hls&{q}"
                ))
                .token(&t),
            )
            .await;
        let text = String::from_utf8(r.body.to_vec()).unwrap();
        let bits = text
            .split("BANDWIDTH=")
            .nth(1)
            .unwrap_or_else(|| panic!("{text}"));
        let bits: i64 = bits.split([',', '\n']).next().unwrap().parse().unwrap();
        assert!(kbps.contains(&(bits / 1000)), "{q}: {text}");
    }
}

const PROBE: (&str, &str) = ("range", "bytes=0-1");
const AVPLAYER: (&str, &str) = (
    "user-agent",
    "AppleCoreMedia/1.0.0.21F90 (iPhone; U; CPU OS 17_5_1 like Mac OS X; en_us)",
);

/// A player that asks for the first two bytes before anything else does not wait for a long song:
/// it gets the growing file. Apple's player takes no file of unknown length, it is led to the
/// playlist of the song. Both hear all of it. The time stands still but for the playlist.
#[tokio::test(start_paused = true)]
async fn a_player_that_probes_a_long_song_starts_at_once() {
    use http_body_util::BodyExt;
    if !have_ffmpeg() {
        return;
    }
    let gate = Gate::new("probe");
    let (w, m) = gate.world("probe");
    noise(&w, &m, 48);
    let t = w.login("alice").await;
    for q in [
        "Container=mp3&AudioCodec=mp3",
        "Container=m4a&AudioCodec=aac&TranscodingContainer=m4a",
    ] {
        let uri = format!(
            "/Audio/{}/universal?{q}&MaxStreamingBitrate=128000",
            m.t_flac
        );
        let r = gate
            .while_held(&mut Box::pin(opened_with(&w, &t, &uri, &[PROBE, AVPLAYER])))
            .await
            .unwrap_or_else(|| panic!("{q}: the player waits"));
        assert_eq!(r.status(), StatusCode::TEMPORARY_REDIRECT, "{q}");
        let to = r.headers()["location"].to_str().unwrap().to_owned();
        assert!(to.starts_with("master.m3u8?"), "{to}");
        gate.given_up();
        tokio::time::resume();
        let world = &w;
        let page = |rest: String| {
            let uri = format!("/Audio/{}/{rest}", m.t_flac);
            // The address alone has to do: a player does not send the headers of the app along.
            async move { world.send(get(&uri)).await }
        };
        let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
        let master = page(to).await;
        assert_eq!(master.status, StatusCode::OK);
        let master = text(&master.body);
        let main = master.lines().find(|l| l.starts_with("main.m3u8")).unwrap();
        let main = text(&page(main.to_owned()).await.body);
        assert!(main.contains("#EXT-X-ENDLIST"), "{main}");
        let init = main.lines().find(|l| l.starts_with("#EXT-X-MAP")).unwrap();
        let mut song = page(init.split('"').nth(1).unwrap().to_owned())
            .await
            .body
            .to_vec();
        for s in main.lines().filter(|l| l.starts_with("hls1/")) {
            let part = page(s.to_owned()).await;
            assert_eq!(part.status, StatusCode::OK, "{s}");
            song.extend(part.body);
        }
        let secs = decoded_secs(&song, "probe-hls.m4a");
        assert!((secs - 48.0).abs() < 0.1, "{q}: the playlist has {secs} s");

        tokio::time::pause();
        let r = gate
            .while_held(&mut Box::pin(opened_with(&w, &t, &uri, &[PROBE])))
            .await
            .unwrap_or_else(|| panic!("{q}: the probe waits"));
        assert_eq!(r.status(), StatusCode::OK, "{q}");
        // No length is named and no part is promised.
        assert!(!r.headers().contains_key("content-length"));
        assert!(!r.headers().contains_key("content-range"));
        assert_eq!(r.headers()["accept-ranges"], "none");
        gate.open();
        let all = r.into_body().collect().await.unwrap().to_bytes();
        let secs = decoded_secs(&all, "probe-grown");
        assert!((secs - 48.0).abs() < 0.1, "{q}: the file has {secs} s");

        // Finished: an exact answer to the probe, for Apple's player too.
        let done = w.send(get(&uri).token(&t)).await.body.len();
        let r = opened_with(&w, &t, &uri, &[PROBE, AVPLAYER]).await;
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT, "{q}");
        assert_eq!(r.headers()["content-range"], format!("bytes 0-1/{done}"));
        gate.shut();
    }
    // A short song is worth the wait: its length is right from the first answer on.
    noise(&w, &m, 8);
    let uri = format!(
        "/Audio/{}/universal?Container=mp3&AudioCodec=mp3&MaxStreamingBitrate=96000",
        m.t_flac
    );
    let mut req = Box::pin(opened_with(&w, &t, &uri, &[PROBE, AVPLAYER]));
    let early = gate.while_held(&mut req).await;
    assert!(early.is_none(), "{:?}", early.unwrap().status());
    gate.open();
    assert_eq!(req.await.status(), StatusCode::PARTIAL_CONTENT);
}

/// The highest sample rate an app takes holds for a song that comes as a file, and a copy made for
/// one app is not handed to another that takes more.
#[tokio::test]
async fn a_song_as_a_file_keeps_to_the_sample_rate() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = converting_world("hz", std::path::Path::new("ffmpeg"));
    noise(&w, &m, 4);
    let t = w.login("alice").await;
    for (q, name, want) in [
        ("universal?Container=mp3&AudioCodec=mp3", "a.mp3", "44100"),
        (
            "universal?Container=mp3&AudioCodec=mp3&MaxAudioSampleRate=32000",
            "b.mp3",
            "32000",
        ),
        (
            "universal?Container=mp3&AudioCodec=mp3&MaxAudioSampleRate=23000",
            "c.mp3",
            "22050",
        ),
        (
            "stream.mp3?AudioCodec=mp3&AudioSampleRate=24000",
            "d.mp3",
            "24000",
        ),
        (
            "universal?Container=m4a&AudioCodec=aac&MaxAudioSampleRate=32000",
            "e.m4a",
            "32000",
        ),
        ("universal?Container=m4a&AudioCodec=aac", "f.m4a", "44100"),
        (
            "universal?Container=ogg&AudioCodec=flac&MaxAudioSampleRate=32000",
            "g.flac",
            "32000",
        ),
        // From a place inside the song: no copy, a live conversion.
        (
            "universal?Container=mp3&AudioCodec=mp3&MaxAudioSampleRate=32000&StartTimeTicks=10000000",
            "h.mp3",
            "32000",
        ),
    ] {
        let r = w
            .send(get(&format!("/Audio/{}/{q}", m.t_flac)).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{q}");
        let a = audio(&probe(&r.body, name));
        assert_eq!(a["sample_rate"], want, "{q}: {a}");
    }
}
