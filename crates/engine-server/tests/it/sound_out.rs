//! What converted sound of a film really is, measured with ffprobe: channels and bitrate follow the
//! request, the app's profile and the file, and the segments join without a gap.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::{Method, StatusCode};
use engine_server::{Config, boot, default_scanner};
use serde_json::{Value, json};

use crate::transcode::{call, have_ffmpeg, js};

/// 14 s of H.264 with `channels` tones in `codec`.
fn film(root: &Path, name: &str, channels: u32, codec: &str) {
    let dir = root.join(format!("media/Movies/{name} (2020)"));
    std::fs::create_dir_all(&dir).unwrap();
    let noise = (0..channels)
        .map(|i| format!("0.2*sin({}*t)+0.1*random({i})", 1000 + i * 700))
        .collect::<Vec<_>>()
        .join("|");
    let layout = ["", "mono", "stereo", "", "quad", "5.0", "5.1"][channels as usize];
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=14:size=320x240:rate=25")
        .args(["-f", "lavfi", "-i"])
        .arg(format!("aevalsrc={noise}:s=48000:d=14:c={layout}"))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .args(["-x264-params", "keyint=50:min-keyint=50:scenecut=0"])
        .args(["-c:a", codec, "-b:a", "448k"])
        .arg(dir.join(format!("{name} (2020).mkv")))
        .status()
        .unwrap()
        .success();
    assert!(ok, "{name}");
}

struct App {
    r: Router,
    core: engine_core::Core,
    token: String,
}

impl App {
    async fn get(&self, uri: &str) -> Vec<u8> {
        let h = [("x-emby-token", self.token.as_str())];
        let (st, b) = call(&self.r, Method::GET, uri, &h, None).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        b
    }

    /// `(TranscodingUrl, first audio stream as it is after all segments)`.
    async fn play(&self, name: &str, body: Value) -> (String, Value) {
        let l = js(&self
            .get("/Items?Recursive=true&IncludeItemTypes=Movie")
            .await);
        let id = l["Items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["Name"] == name)
            .unwrap_or_else(|| panic!("{name}: {l}"))["Id"]
            .as_str()
            .unwrap()
            .to_owned();
        let h = [("x-emby-token", self.token.as_str())];
        let uri = format!("/Items/{id}/PlaybackInfo");
        let (_, b) = call(&self.r, Method::POST, &uri, &h, Some(body)).await;
        let url = js(&b)["MediaSources"][0]["TranscodingUrl"]
            .as_str()
            .unwrap_or_else(|| panic!("{}", js(&b)))
            .to_owned();
        let a = self.sound(&id, &url).await;
        (url, a)
    }

    /// Segment `n` of a play session of its own (a player that jumps there), behind its init part.
    async fn jump(&self, id: &str, url: &str, n: u32) -> Vec<u8> {
        let own = format!("PlaySessionId=jump{n}&");
        let rest = url.split_once("PlaySessionId=").unwrap().1;
        let tail = format!("{own}{}", rest.split_once('&').unwrap().1);
        let mut file = self
            .get(&format!("/videos/{id}/hls1/main/-1.mp4?{tail}"))
            .await;
        file.extend(
            self.get(&format!("/videos/{id}/hls1/main/{n}.mp4?{tail}"))
                .await,
        );
        let h = [("x-emby-token", self.token.as_str())];
        let end = format!("/Videos/ActiveEncodings?deviceId=t1&playSessionId=jump{n}");
        let _ = call(&self.r, Method::DELETE, &end, &h, None).await;
        file
    }

    /// Every segment of the stream at `url`, joined and measured.
    async fn sound(&self, id: &str, url: &str) -> Value {
        let master = String::from_utf8(self.get(url).await).unwrap();
        let main = master.lines().find(|l| l.starts_with("main.m3u8")).unwrap();
        let pl = String::from_utf8(self.get(&format!("/videos/{id}/{main}")).await).unwrap();
        let init = pl.lines().find(|l| l.starts_with("#EXT-X-MAP")).unwrap();
        let mut file = self
            .get(&format!("/videos/{id}/{}", init.split('"').nth(1).unwrap()))
            .await;
        for s in pl.lines().filter(|l| l.starts_with("hls1/")) {
            file.extend(self.get(&format!("/videos/{id}/{s}")).await);
        }
        // One person may only have a few conversions open: this one is over.
        let ps = url.split("PlaySessionId=").nth(1).unwrap();
        let ps = ps.split('&').next().unwrap();
        let end = format!("/Videos/ActiveEncodings?deviceId=t1&playSessionId={ps}");
        let h = [("x-emby-token", self.token.as_str())];
        let (st, _) = call(&self.r, Method::DELETE, &end, &h, None).await;
        assert!(st.is_success(), "{st}");
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), &file).unwrap();
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "a:0", "-show_streams"])
            .args([
                "-show_entries",
                "packet=pts_time,duration_time,size",
                "-of",
                "json",
            ])
            .arg(f.path())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let num = |p: &Value, k: &str| p[k].as_str().unwrap().parse::<f64>().unwrap();
        let mut p = v["packets"].as_array().unwrap().clone();
        // ffprobe before 9 names no length for the very first packet: it lasts until the second.
        if p[0]["duration_time"].is_null() {
            let lasts = num(&p[1], "pts_time") - num(&p[0], "pts_time");
            assert!(
                (0.0..0.1).contains(&lasts),
                "a gap of {lasts} s at the start"
            );
            p[0]["duration_time"] = json!(lasts.to_string());
        }
        for w in p.windows(2) {
            let gap = num(&w[1], "pts_time") - num(&w[0], "pts_time") - num(&w[0], "duration_time");
            assert!(gap.abs() < 0.001, "a gap of {gap} s: {w:?}");
        }
        let secs: f64 = p.iter().map(|x| num(x, "duration_time")).sum();
        assert!((secs - 14.0).abs() < 0.1, "{secs} s of sound");
        let bits: f64 = p.iter().map(|x| num(x, "size") * 8.0).sum();
        let mut a = v["streams"][0].clone();
        a["measured"] = json!((bits / secs / 1000.0) as i64);
        a["sizes"] = p.iter().map(|x| x["size"].clone()).collect();
        a
    }
}

/// The boxes of an mp4 file: name and content.
fn boxes(mut b: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut all = Vec::new();
    while b.len() >= 8 {
        let n = num32(b, 0) as usize;
        all.push((&b[4..8], &b[8..n]));
        b = &b[n..];
    }
    all
}

fn inner<'a>(b: &'a [u8], name: &[u8]) -> &'a [u8] {
    boxes(b).into_iter().find(|x| x.0 == name).unwrap().1
}

fn num32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// When the first picture of an init part and one segment is to be shown, as the file says it and
/// browsers do it: decode time plus offset minus edit list. Not from ffprobe: it adds the largest
/// negative offset to every picture, and ffmpeg 7 writes negative ones where ffmpeg 9 writes an edit
/// list for the same times.
fn first_picture(file: &[u8]) -> f64 {
    let track = inner(inner(file, b"moov"), b"trak");
    let mdhd = inner(inner(track, b"mdia"), b"mdhd");
    let scale = f64::from(num32(mdhd, if mdhd[0] == 1 { 20 } else { 12 }));
    let skip = boxes(track).iter().find(|x| x.0 == b"edts").map_or(0, |e| {
        let elst = inner(e.1, b"elst");
        assert_eq!((elst[0], num32(elst, 4)), (0, 1), "one short edit");
        num32(elst, 12)
    });
    let traf = inner(inner(file, b"moof"), b"traf");
    assert_eq!(num32(inner(traf, b"tfhd"), 4), 1, "the picture comes first");
    let tfdt = inner(traf, b"tfdt");
    let start = if tfdt[0] == 1 {
        f64::from(num32(tfdt, 4)) * 4_294_967_296.0 + f64::from(num32(tfdt, 8))
    } else {
        f64::from(num32(tfdt, 4))
    };
    let trun = inner(traf, b"trun");
    let flags = num32(trun, 0);
    let has = |f: u32| if flags & f == 0 { 0 } else { 4 };
    assert_ne!(flags & 0x800, 0, "pictures with offsets");
    let at = 8 + has(1) + has(4) + has(0x100) + has(0x200) + has(0x400);
    (start + f64::from(num32(trun, at).cast_signed()) - f64::from(skip)) / scale
}

/// Time, length and size of every sound packet of a file.
fn sound_packets(file: &Path) -> Vec<(f64, f64, String)> {
    let out = Command::new("ffprobe")
        .args("-v error -select_streams a:0 -of json -show_entries".split(' '))
        .arg("packet=pts_time,duration_time,size")
        .arg(file)
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let sec = |p: &Value, k: &str| p[k].as_str().map_or(0.0, |x| x.parse().unwrap());
    let all = v["packets"].as_array().unwrap().iter();
    all.map(|p| {
        let size = p["size"].as_str().unwrap().to_owned();
        (sec(p, "pts_time"), sec(p, "duration_time"), size)
    })
    .collect()
}

async fn app(root: &Path) -> App {
    let cfg = Config {
        config_dir: root.join("config"),
        cache_dir: root.join("cache"),
        media_dir: root.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot(&cfg, default_scanner());
    let t = Instant::now();
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        assert!(t.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let auth = r#"MediaBrowser Client="Test", Device="Mac", DeviceId="t1", Version="1""#;
    let (_, b) = call(
        &app.router,
        Method::POST,
        "/Users/AuthenticateByName",
        &[("authorization", auth)],
        Some(json!({"Username": "alice", "Pw": "correct horse"})),
    )
    .await;
    App {
        token: js(&b)["AccessToken"].as_str().unwrap().to_owned(),
        r: app.router,
        core: app.core.unwrap(),
    }
}

/// An app that takes only AAC; `more` goes into its HLS entry.
fn aac(more: Value) -> Value {
    let mut hls = json!({"Container": "mp4", "Type": "Video", "Protocol": "hls", "VideoCodec": "h264", "AudioCodec": "aac"});
    for (k, v) in more.as_object().unwrap() {
        hls[k] = v.clone();
    }
    json!({"DeviceProfile": {
        "MaxStreamingBitrate": 100_000_000,
        "DirectPlayProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac"}],
        "TranscodingProfiles": [hls],
    }})
}

#[tokio::test(flavor = "multi_thread")]
async fn converted_sound_follows_the_app_and_the_file() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    film(tmp.path(), "Six", 6, "ac3");
    film(tmp.path(), "Two", 2, "ac3");
    film(tmp.path(), "One", 1, "ac3");
    film(tmp.path(), "SixAac", 6, "aac");
    let a = app(tmp.path()).await;
    let six = json!({"MaxAudioChannels": "6"});
    let mut asked = aac(six.clone());
    asked["MaxAudioChannels"] = json!(2);
    let mut limited = aac(json!({}));
    limited["DeviceProfile"]["CodecProfiles"] = json!([{"Type": "VideoAudio", "Codec": "aac", "Conditions": [
        {"Condition": "LessThanEqual", "Property": "AudioChannels", "Value": "2", "IsRequired": false},
        {"Condition": "LessThanEqual", "Property": "AudioBitrate", "Value": "160000", "IsRequired": false}]}]);
    // (film, request, channels, what the sound may weigh in kbit/s)
    for (name, body, channels, kbps) in [
        // 5.1 stays 5.1 for an app that takes it, with room for six channels.
        ("Six", aac(six.clone()), 6, 500..=700),
        ("Six", aac(json!({})), 6, 500..=700),
        // Stereo for an app that says so, wherever it says it.
        ("Six", aac(json!({"MaxAudioChannels": "2"})), 2, 215..=275),
        ("Six", asked, 2, 215..=275),
        ("Six", limited, 2, 130..=170),
        // Channels the file does not have are not made up.
        ("Two", aac(six.clone()), 2, 215..=275),
        ("One", aac(six), 1, 100..=145),
        // Sound the app could take is not copied with more channels than it can.
        (
            "SixAac",
            aac(json!({"MaxAudioChannels": "2"})),
            2,
            215..=275,
        ),
    ] {
        let (url, s) = a.play(name, body).await;
        assert_eq!(s["codec_name"], "aac", "{name} {url}: {s}");
        assert_eq!(s["channels"], channels, "{name} {url}: {s}");
        let m = s["measured"].as_i64().unwrap();
        assert!(kbps.contains(&m), "{name} {url}: {m} kbit/s, not {kbps:?}");
    }
    // The same sound as it is still goes through untouched.
    let (url, s) = a.play("SixAac", aac(json!({}))).await;
    assert!(url.contains("AudioCodec=copy"), "{url}");
    assert_eq!(s["channels"], 6);
}

/// An app that builds the address itself: its own numbers count, and without any the sound is stereo.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_without_playback_info_is_obeyed_too() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    film(tmp.path(), "Six", 6, "ac3");
    let a = app(tmp.path()).await;
    let l = js(&a.get("/Items?Recursive=true&IncludeItemTypes=Movie").await);
    let id = l["Items"][0]["Id"].as_str().unwrap().to_owned();
    for (n, (q, channels, kbps)) in [
        ("AudioBitrate=128000&MaxAudioChannels=2", 2, 100..=145),
        (
            "AudioBitRate=384000&TranscodingMaxAudioChannels=6",
            6,
            330..=420,
        ),
        ("", 2, 215..=275),
    ]
    .into_iter()
    .enumerate()
    {
        let url = format!(
            "/Videos/{id}/master.m3u8?PlaySessionId=own{n}&VideoCodec=copy&AudioCodec=aac&{q}"
        );
        let s = a.sound(&id, &url).await;
        assert_eq!(s["channels"], channels, "{q}: {s}");
        let m = s["measured"].as_i64().unwrap();
        assert!(kbps.contains(&m), "{q}: {m} kbit/s, not {kbps:?}");
    }
}

/// A 96 kHz track (a concert) comes at a rate every app's AAC decoder knows.
#[tokio::test(flavor = "multi_thread")]
async fn aac_never_has_more_than_48_khz() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("media/Movies/High (2020)");
    std::fs::create_dir_all(&dir).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=14:size=320x240:rate=25")
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=96000:duration=14",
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
            "flac",
        ])
        .arg(dir.join("High (2020).mkv"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let a = app(tmp.path()).await;
    let (_, s) = a.play("High", aac(json!({}))).await;
    assert_eq!(s["sample_rate"], "48000", "{s}");
}

/// Only the picture is converted: sound the app takes goes through as it is, without a gap, and in
/// step with the picture where a player jumps in.
#[tokio::test(flavor = "multi_thread")]
async fn sound_the_app_plays_is_copied_beside_a_converted_picture() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    film(tmp.path(), "TwoAac", 2, "aac");
    film(tmp.path(), "SixAac", 6, "aac");
    let a = app(tmp.path()).await;
    a.core
        .settings()
        .set_bool(engine_core::settings::Key::TranscodingEnabled, true, 1)
        .unwrap();
    let small = |more: Value| {
        let mut b = aac(more);
        b["DeviceProfile"]["CodecProfiles"] = json!([{"Type": "Video", "Codec": "h264", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "Width", "Value": "160", "IsRequired": true}]}]);
        b
    };
    for (name, channels) in [("TwoAac", 2), ("SixAac", 6)] {
        let (url, s) = a.play(name, small(json!({}))).await;
        assert!(url.contains("VideoCodec=h264"), "{url}");
        assert!(url.contains("AudioCodec=copy"), "{url}");
        assert_eq!(s["codec_name"], "aac", "{s}");
        assert_eq!(s["channels"], channels, "{s}");
        // Packet for packet the sound of the file. Its rate proves nothing with an older ffmpeg, whose
        // encoder leaves this file far below the 448 kbit/s it was asked for.
        let file = format!("media/Movies/{name} (2020)/{name} (2020).mkv");
        let was = sound_packets(&tmp.path().join(file));
        let sizes: Vec<Value> = was.iter().map(|p| json!(p.2)).collect();
        let is = s["sizes"].as_array().unwrap();
        assert!(is.len() > 600, "{name}: {} packets", is.len());
        assert!(
            sizes.windows(is.len()).any(|w| w == is),
            "{name}: converted"
        );
        let id = url.split('/').nth(2).unwrap();
        // Both segments: how late the picture is, and how late the very same sound of the film is.
        let mut late = Vec::new();
        let mut ends = 0.0;
        for n in [0, 1] {
            let part = a.jump(id, &url, n).await;
            let picture =
                first_picture(&part) - f64::from(n) * f64::from(engine_ffmpeg::ENCODE_SEGMENT_SECS);
            let f = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(f.path(), &part).unwrap();
            let is = sound_packets(f.path());
            let at = was
                .windows(20)
                .position(|w| w.iter().zip(&is[1..]).all(|(x, y)| x.2 == y.2))
                .expect("the film's own sound");
            let sound = is[1].0 - was[at].0;
            let both = format!("{name} {n}: sound {sound} s late, picture {picture} s late");
            assert!((sound - picture).abs() < 0.03, "{both}");
            assert!((0.0..0.1).contains(&picture), "{both}");
            if n == 1 {
                assert!((is[0].0 - ends).abs() < 0.03, "{ends} then {:?}", is[0]);
            }
            ends = is.last().map(|p| p.0 + p.1).unwrap();
            late.push(picture);
        }
        assert!(
            (late[1] - late[0]).abs() < 0.002,
            "one line of time: {late:?}"
        );
    }
    // More channels than the app takes, or no room on the line: converted as before.
    let (url, s) = a
        .play("SixAac", small(json!({"MaxAudioChannels": "2"})))
        .await;
    assert!(url.contains("AudioCodec=aac"), "{url}");
    assert_eq!(s["channels"], 2, "{s}");
    let mut slow = small(json!({}));
    slow["DeviceProfile"]["MaxStreamingBitrate"] = json!(600_000);
    let (url, _) = a.play("TwoAac", slow).await;
    assert!(url.contains("AudioCodec=aac"), "{url}");
}

/// An app that takes less than 48 kHz gets less, by its profile and by its own address.
#[tokio::test(flavor = "multi_thread")]
async fn the_sample_rate_an_app_names_is_kept() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    film(tmp.path(), "Two", 2, "ac3");
    film(tmp.path(), "TwoAac", 2, "aac");
    let a = app(tmp.path()).await;
    let mut p = aac(json!({}));
    p["DeviceProfile"]["CodecProfiles"] = json!([{"Type": "VideoAudio", "Codec": "aac", "Conditions": [
        {"Condition": "LessThanEqual", "Property": "AudioSampleRate", "Value": "44100", "IsRequired": false}]}]);
    for name in ["Two", "TwoAac"] {
        let (url, s) = a.play(name, p.clone()).await;
        assert_eq!(s["sample_rate"], "44100", "{url}: {s}");
        let id = url.split('/').nth(2).unwrap();
        for (n, (q, want)) in [
            ("AudioCodec=aac&AudioSampleRate=32000", "32000"),
            ("MaxAudioSampleRate=40000", "32000"),
            ("AudioCodec=aac", "48000"),
        ]
        .into_iter()
        .enumerate()
        {
            let url = format!("/Videos/{id}/master.m3u8?PlaySessionId=hz{n}&VideoCodec=copy&{q}");
            let s = a.sound(id, &url).await;
            assert_eq!(s["sample_rate"], want, "{name} {q}: {s}");
        }
    }
}

/// The playlist of a film whose picture goes through untouched names what the file weighs.
#[tokio::test(flavor = "multi_thread")]
async fn a_copied_film_names_its_weight() {
    if !have_ffmpeg() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    film(tmp.path(), "Two", 2, "ac3");
    let a = app(tmp.path()).await;
    let (url, _) = a.play("Two", aac(json!({}))).await;
    assert!(url.contains("VideoCodec=copy"), "{url}");
    let id = url.split('/').nth(2).unwrap();
    let file = tmp.path().join("media/Movies/Two (2020)/Two (2020).mkv");
    let whole = std::fs::metadata(file).unwrap().len() as f64 * 8.0 / 14.0;
    for (n, (q, sound)) in [
        ("AudioCodec=copy", 448_000.0),
        ("AudioCodec=aac&AudioBitrate=128000", 128_000.0),
    ]
    .into_iter()
    .enumerate()
    {
        let uri = format!("/Videos/{id}/master.m3u8?PlaySessionId=w{n}&VideoCodec=copy&{q}");
        let text = String::from_utf8(a.get(&uri).await).unwrap();
        let bits = text.split("BANDWIDTH=").nth(1).unwrap();
        let bits: f64 = bits.split([',', '\n']).next().unwrap().parse().unwrap();
        let real = whole - 448_000.0 + sound;
        // Never less than it weighs, and at most a quarter more.
        assert!(
            (real..real * 1.25).contains(&bits),
            "{q}: {bits}, really {real}"
        );
    }
}
