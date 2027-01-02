//! Playback decision (DirectPlay / DirectStream / Transcode) from the client's device profile,
//! and the use cases around `engine-ffmpeg` sessions. The profile is read leniently: unknown
//! keys are ignored, a missing list means "any".

use engine_domain::{EngineError, FileKind, FileRow, Id, Result, StreamKind, StreamRow};
use engine_ffmpeg::argv::{AudioMode, VideoMode};
use engine_ffmpeg::{OpenRequest, SegmentFile, SessionInfo, Waiter};
use serde_json::Value;

use crate::audio_out;
use crate::conditions::{self, AudioFacts, Conditions, Rate, Reasons, VideoFacts};
use crate::library::SourceView;
use crate::safefile::open_inside;
use crate::{Core, Session};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vid {
    Copy,
    H264,
    /// Only when the admin turned HEVC output on and the GPU proved it.
    Hevc,
}

/// Shown when a Dolby Vision profile 5 file would have to be converted.
pub const DV5_TEXT: &str = "Dieses Dolby-Vision-Video (Profil 5) lässt sich auf diesem Server nicht ohne falsche Farben umwandeln. Spiel es in einer App, die Dolby Vision kann.";

/// HDR10, HDR10+ or HLG: what the stream says about its transfer curve or range.
pub fn is_hdr_stream(s: &engine_domain::StreamRow) -> bool {
    let tr = s
        .color_transfer
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let range = s.video_range.as_deref().unwrap_or("").to_ascii_lowercase();
    tr == "smpte2084"
        || tr == "arib-std-b67"
        || matches!(range.as_str(), "hdr10" | "hlg" | "hdr10plus" | "hdr")
}

/// What the stream carries after the plan, for the `EXT-X-STREAM-INF` attributes: copy takes the
/// source stream's codec, profile, level, depth and transfer; an encode is SDR (HDR is tone
/// mapped) in the encoder's profile, scaled to `max_height`; the audio is the chosen track
/// (copy) or AAC.
pub fn plan_attrs(
    info: Option<&engine_domain::Tier1Info>,
    video: &VideoMode,
    audio: &AudioMode,
    audio_index: Option<i32>,
    audio_only: bool,
) -> engine_ffmpeg::codecs::MasterAttrs {
    use engine_ffmpeg::codecs::{AudioOut, MasterAttrs, VideoOut, video_range};
    let Some(info) = info else {
        return MasterAttrs::default();
    };
    let vs = info
        .streams
        .iter()
        .find(|x| x.kind == Some(StreamKind::Video));
    let scaled = |max_height: Option<u32>| -> (Option<u32>, Option<u32>) {
        let (w, h) = vs.map_or((None, None), StreamRow::upright);
        match (w, h, max_height) {
            (Some(w), Some(h), Some(m)) if m > 0 && m < h => {
                let nw = (u64::from(w) * u64::from(m) / u64::from(h)) as u32;
                (Some(nw & !1), Some(m))
            }
            (w, h, _) => (w, h),
        }
    };
    let (vw, vh) = match video {
        VideoMode::H264 { max_height, .. } | VideoMode::Hevc { max_height, .. } => {
            scaled(*max_height)
        }
        _ => (vs.and_then(|v| v.width), vs.and_then(|v| v.height)),
    };
    let v = match (video, vs) {
        _ if audio_only => None,
        (VideoMode::None, _) | (_, None) => None,
        (VideoMode::Copy { .. }, Some(s)) => Some(VideoOut {
            codec: s.codec.as_deref().unwrap_or(""),
            profile: s.profile.as_deref(),
            level: s.level,
            bit_depth: s.bit_depth,
            width: vw,
            height: vh,
            frame_rate: s.frame_rate,
            range: video_range(s.color_transfer.as_deref(), s.video_range.as_deref()),
        }),
        (VideoMode::H264 { .. }, Some(s)) => Some(VideoOut {
            codec: "h264",
            profile: Some("High"),
            level: None,
            bit_depth: Some(8),
            width: vw,
            height: vh,
            frame_rate: s.frame_rate,
            range: Some("SDR"),
        }),
        (VideoMode::Hevc { ten_bit, .. }, Some(s)) => Some(VideoOut {
            codec: "hevc",
            profile: Some(if *ten_bit { "Main 10" } else { "Main" }),
            level: None,
            bit_depth: Some(if *ten_bit { 10 } else { 8 }),
            width: vw,
            height: vh,
            frame_rate: s.frame_rate,
            range: Some("SDR"),
        }),
    };
    let chosen = {
        let audios: Vec<_> = info
            .streams
            .iter()
            .filter(|x| x.kind == Some(StreamKind::Audio))
            .collect();
        audio_index
            .and_then(|i| audios.iter().find(|x| i64::from(x.idx) == i64::from(i)))
            .or_else(|| audios.iter().find(|x| x.is_default))
            .or(audios.first())
            .copied()
    };
    let a = match audio {
        AudioMode::Aac { .. } => Some(AudioOut {
            codec: "aac",
            profile: None,
        }),
        AudioMode::Copy => chosen.and_then(|s| {
            Some(AudioOut {
                codec: s.codec.as_deref()?,
                profile: s.profile.as_deref(),
            })
        }),
    };
    MasterAttrs::new(v.as_ref(), a.as_ref())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aud {
    Copy,
    Aac,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

/// Converted sound: what the app may get and what the file has room for ([`audio_out`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sound {
    pub channels: u8,
    /// bit/s
    pub bitrate: u32,
    /// The highest sample rate the app takes, when it names one.
    pub max_sample_rate: Option<u32>,
}

/// How a song is converted that the app cannot play as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Song {
    /// `mp3`, `aac`, `opus` or `flac`.
    pub codec: &'static str,
    /// The file it comes in (`mp3`, `aac`, `m4a`, `ogg`, `flac`), or the segments' for a playlist.
    pub container: &'static str,
    /// As a playlist; else as one file.
    pub hls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayDecision {
    pub method: PlayMethod,
    pub video: Vid,
    pub audio: Aud,
    /// Global index of the audio stream to play (`None`: the default one).
    pub audio_index: Option<i32>,
    pub max_bitrate: Option<u32>,
    /// Set when the sound is converted.
    pub sound: Option<Sound>,
    /// Set for a song that is converted by the audio entries of the profile.
    pub song: Option<Song>,
    pub reasons: Vec<&'static str>,
}

#[derive(Debug, Clone, Default)]
struct Entry {
    containers: Vec<String>,
    video: Vec<String>,
    audio: Vec<String>,
    /// `MaxAudioChannels` of a `TranscodingProfile`.
    max_channels: Option<u8>,
    hls: bool,
}

/// The parts of a Jellyfin `DeviceProfile` and of the `PlaybackInfo` body that decide the method.
#[derive(Debug, Clone, Default)]
pub struct ClientProfile {
    direct: Vec<Entry>,
    trans: Vec<Entry>,
    /// The `Type: Audio` entries: they decide for songs.
    direct_audio: Vec<Entry>,
    trans_audio: Vec<Entry>,
    /// `MusicStreamingTranscodingBitrate`.
    music_bitrate: Option<i64>,
    /// `CodecProfiles` and `ContainerProfiles`.
    pub cond: Conditions,
    pub max_bitrate: Option<i64>,
    pub allow_direct_play: Option<bool>,
    pub allow_direct_stream: Option<bool>,
    pub allow_transcoding: Option<bool>,
    pub audio_index: Option<i32>,
    pub max_audio_channels: Option<i32>,
}

pub(crate) fn key<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    let o = v.as_object()?;
    o.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

pub(crate) fn list(v: &Value, name: &str) -> Vec<String> {
    key(v, name)
        .and_then(Value::as_str)
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// A number that apps send as a number or as text.
fn number(v: &Value, name: &str) -> Option<i64> {
    let v = key(v, name)?;
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// The song entries of one list, in the app's order.
fn audio_entries(profile: &Value, name: &str) -> Vec<Entry> {
    key(profile, name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| {
            key(e, "Type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("audio"))
        })
        .map(|e| entry(e, "http"))
        .collect()
}

fn entry(e: &Value, protocol: &str) -> Entry {
    Entry {
        containers: list(e, "Container"),
        video: list(e, "VideoCodec"),
        audio: list(e, "AudioCodec"),
        max_channels: number(e, "MaxAudioChannels")
            .filter(|n| *n > 0)
            .map(|n| u8::try_from(n).unwrap_or(u8::MAX)),
        hls: key(e, "Protocol")
            .and_then(Value::as_str)
            .unwrap_or(protocol)
            .eq_ignore_ascii_case("hls"),
    }
}

fn entries(profile: &Value, name: &str, hls_only: bool) -> Vec<Entry> {
    key(profile, name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| {
            let ty = key(e, "Type").and_then(Value::as_str).unwrap_or("Video");
            ty.eq_ignore_ascii_case("video") && (!hls_only || entry(e, "hls").hls)
        })
        .map(|e| entry(e, "hls"))
        .collect()
}

impl ClientProfile {
    pub fn new(profile: &Value) -> Self {
        ClientProfile {
            direct: entries(profile, "DirectPlayProfiles", false),
            trans: entries(profile, "TranscodingProfiles", true),
            direct_audio: audio_entries(profile, "DirectPlayProfiles"),
            trans_audio: audio_entries(profile, "TranscodingProfiles"),
            music_bitrate: number(profile, "MusicStreamingTranscodingBitrate").filter(|b| *b > 0),
            cond: Conditions::new(profile),
            max_bitrate: key(profile, "MaxStreamingBitrate").and_then(Value::as_i64),
            ..Default::default()
        }
    }

    /// A player that takes these containers and codecs as they are and HLS with the same codecs.
    pub fn plain(containers: Vec<String>, video: Vec<String>, audio: Vec<String>) -> Self {
        let hls = containers.iter().any(|c| c == "hls");
        let entry = |containers| Entry {
            containers,
            video: video.clone(),
            audio: audio.clone(),
            ..Entry::default()
        };
        ClientProfile {
            trans: hls.then(|| entry(vec!["ts".into()])).into_iter().collect(),
            direct: vec![entry(containers)],
            ..Default::default()
        }
    }

    /// The client said nothing about what it plays.
    pub fn is_silent(&self) -> bool {
        self.direct.is_empty() && self.trans.is_empty()
    }

    /// The client plays an HLS stream made for it.
    pub fn takes_hls(&self) -> bool {
        !self.trans.is_empty() && self.allow_transcoding != Some(false)
    }
}

/// What the probe says about one source.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub containers: Vec<String>,
    pub video: Option<String>,
    pub audio: Option<String>,
    pub audio_pos: u32,
    pub audio_index: Option<i32>,
    /// What the file weighs: the probe's number, else size over duration.
    pub bitrate: Option<i64>,
    /// Only for a file nobody knows the weight of: what such a file usually weighs at most. A limit
    /// below it counts as exceeded. `None` (live TV): not judged.
    pub typical: Option<i64>,
    /// Details of the first video stream, for `CodecProfiles` / `ContainerProfiles`.
    pub video_info: Option<VideoFacts>,
    /// Details of the chosen audio stream.
    pub audio_info: Option<AudioFacts>,
}

pub fn facts(src: &SourceView, audio_index: Option<i32>) -> Facts {
    let bits = |b: u64| i64::try_from(b).unwrap_or(i64::MAX);
    let rate = conditions::rate_of(src);
    let bitrate = rate.and_then(Rate::bps).map(bits);
    let typical = match rate {
        Some(Rate::Unknown { typical }) => Some(bits(typical)),
        _ => None,
    };
    let Some(info) = src.info.as_ref() else {
        return Facts {
            typical,
            ..Facts::default()
        };
    };
    let audios: Vec<_> = info
        .streams
        .iter()
        .filter(|s| s.kind == Some(StreamKind::Audio))
        .collect();
    let chosen = audio_index
        .and_then(|i| audios.iter().position(|s| i64::from(s.idx) == i64::from(i)))
        .or_else(|| audios.iter().position(|s| s.is_default))
        .or(if audios.is_empty() { None } else { Some(0) });
    Facts {
        containers: info
            .container
            .split(',')
            .map(|t| t.trim().to_ascii_lowercase())
            .collect(),
        video: info
            .streams
            .iter()
            .find(|s| s.kind == Some(StreamKind::Video))
            .and_then(|s| s.codec.clone())
            .map(|c| c.to_ascii_lowercase()),
        audio: chosen
            .and_then(|i| audios.get(i))
            .and_then(|s| s.codec.clone())
            .map(|c| c.to_ascii_lowercase()),
        audio_pos: chosen.unwrap_or(0) as u32,
        audio_index: chosen.and_then(|i| audios.get(i)).map(|s| s.idx as i32),
        bitrate,
        typical,
        video_info: info
            .streams
            .iter()
            .find(|s| s.kind == Some(StreamKind::Video))
            .map(|s| VideoFacts {
                width: s.width.map(i64::from),
                height: s.height.map(i64::from),
                bit_depth: s.bit_depth.map(i64::from),
                bitrate: s.bit_rate,
                profile: s.profile.clone(),
                range_type: conditions::range_type(
                    s.video_range.as_deref(),
                    s.dv_profile,
                    s.dv_bl_compat_id,
                    s.dv_el_present,
                    s.hdr10plus,
                ),
                level: s.level.map(f64::from),
                framerate: s.frame_rate,
                // Not stored by the probe: unknown, so only `IsRequired` conditions fail.
                ref_frames: None,
                interlaced: None,
                anamorphic: None,
                codec_tag: None,
                is_avc: None,
                rotation: None,
                num_streams: info.streams.len() as i64,
                num_video: info
                    .streams
                    .iter()
                    .filter(|x| x.kind == Some(StreamKind::Video))
                    .count() as i64,
                num_audio: audios.len() as i64,
            }),
        audio_info: chosen.and_then(|i| audios.get(i)).map(|s| AudioFacts {
            channels: s.channels.map(i64::from),
            bitrate: s.bit_rate,
            sample_rate: s.sample_rate.map(i64::from),
            bit_depth: s.bit_depth.map(i64::from),
            profile: s.profile.clone(),
            secondary: Some(chosen.unwrap_or(0) > 0),
        }),
    }
}

/// The file weighs more than the app's limit, or counts as if it did ([`Facts::typical`]).
fn too_heavy(f: &Facts, p: &ClientProfile) -> bool {
    p.max_bitrate
        .filter(|max| *max > 0)
        .is_some_and(|max| f.bitrate.or(f.typical).is_some_and(|b| b > max))
}

/// Dolby Vision profile 5 has no base layer another screen can show: its picture is never converted.
pub fn is_dv5(src: &SourceView) -> bool {
    src.disc_parts.is_empty()
        && src.info.as_ref().is_some_and(|i| {
            i.streams
                .iter()
                .find(|s| s.kind == Some(StreamKind::Video))
                .is_some_and(|v| v.dv_profile == Some(5))
        })
}

fn any_of(want: &[String], have: Option<&str>) -> bool {
    want.is_empty() || have.is_some_and(|h| want.iter().any(|w| w == h))
}

fn container_ok(want: &[String], have: &[String]) -> bool {
    want.is_empty() || have.iter().any(|h| want.contains(h))
}

pub(crate) const DEFAULT_VIDEO_BITRATE: i64 = 8_000_000;

/// The converted sound of a film: AAC within what the app's HLS entry (`t`), its codec profiles, its
/// request and the line allow. An app that names no limit gets the channels of the file.
fn sound_of(f: &Facts, p: &ClientProfile, t: Option<&Entry>) -> Sound {
    let unknown = AudioFacts::default();
    let a = f.audio_info.as_ref().unwrap_or(&unknown);
    let container = t
        .and_then(|t| t.containers.first())
        .map_or("mp4", String::as_str);
    let (ch, rate, hz) = p.cond.sound_limits("aac", container, a, true);
    let channels = audio_out::channels(a.channels, audio_out::tightest([channel_limit(p, t), ch]));
    Sound {
        channels,
        bitrate: audio_out::bitrate(
            channels,
            audio_out::tightest([rate, p.max_bitrate.map(audio_out::share_of)]),
            None,
        ),
        max_sample_rate: hz,
    }
}

/// What the app says about channels outside of its codec profiles.
fn channel_limit(p: &ClientProfile, t: Option<&Entry>) -> Option<u8> {
    let asked = p
        .max_audio_channels
        .filter(|c| *c > 0)
        .map(|c| u8::try_from(c).unwrap_or(u8::MAX));
    audio_out::tightest([asked, t.and_then(|t| t.max_channels)])
}

/// Less than this shows nothing worth watching. Low enough that picture and sound together stay
/// within the smallest limits players offer (420 kbit/s in Jellyfin Web).
const LEAST_VIDEO_BITRATE: i64 = 200_000;

/// The picture's share of the app's total limit, next to sound of `sound` bit/s.
fn video_share(p: &ClientProfile, sound: i64) -> u32 {
    let total = p
        .max_bitrate
        .map_or(DEFAULT_VIDEO_BITRATE, |max| max - sound);
    total.clamp(LEAST_VIDEO_BITRATE, 200_000_000) as u32
}

/// What a song that goes through as it is weighs at most when the file does not say.
const COPIED_SONG_BITRATE: u32 = 320_000;

/// The bitrate of a converted song when the app names none.
const SONG_BITRATE: i64 = 192_000;

/// What the engine can make for one audio entry of `TranscodingProfiles`.
fn song_for(t: &Entry) -> Option<Song> {
    let song = |codec, container| {
        Some(Song {
            codec,
            container,
            hls: t.hls,
        })
    };
    let codecs = if t.audio.is_empty() {
        &t.containers
    } else {
        &t.audio
    };
    if t.hls {
        return (t.audio.is_empty() || t.audio.iter().any(|c| c == "aac"))
            .then(|| song("aac", "mp4"))?;
    }
    codecs.iter().find_map(|c| match c.as_str() {
        "mp3" => song("mp3", "mp3"),
        "aac" | "m4a" | "mp4" => {
            let m4a = t
                .containers
                .iter()
                .any(|c| matches!(c.as_str(), "m4a" | "mp4" | "m4b"));
            song("aac", if m4a { "m4a" } else { "aac" })
        }
        "opus" => song("opus", "ogg"),
        "flac" => song("flac", "flac"),
        _ => None,
    })
}

/// The method for a song, by the audio entries of the profile (Jellyfin's `BuildAudioItem`). `ext` is
/// the extension of the file. A profile without such entries says nothing about songs: then the
/// film's rules decide, as for an app that plays every sound inside its video player.
fn decide_song(
    f: &Facts,
    ext: &str,
    p: &ClientProfile,
    user_may_transcode: bool,
) -> Option<PlayDecision> {
    if p.direct_audio.is_empty() && p.trans_audio.is_empty() {
        return decide(f, p, user_may_transcode);
    }
    let too_big = too_heavy(f, p);
    let container = f.containers.first().map_or(ext, String::as_str);
    let mut least: Option<(u32, Reasons)> = None;
    for e in &p.direct_audio {
        let mut r: Reasons = 0;
        if !container_ok(&e.containers, &f.containers) && !e.containers.iter().any(|c| c == ext) {
            r |= conditions::CONTAINER_NOT_SUPPORTED;
        }
        if !any_of(&e.audio, f.audio.as_deref()) {
            r |= conditions::AUDIO_CODEC_NOT_SUPPORTED;
        }
        if too_big {
            r |= conditions::CONTAINER_BITRATE;
        }
        if let (Some(c), Some(a)) = (f.audio.as_deref(), f.audio_info.as_ref()) {
            r |= p.cond.audio(c, container, a, false);
        }
        if r == 0 && p.allow_direct_play != Some(false) {
            return Some(PlayDecision {
                method: PlayMethod::DirectPlay,
                video: Vid::Copy,
                audio: Aud::Copy,
                audio_index: f.audio_index,
                max_bitrate: None,
                sound: None,
                song: None,
                reasons: vec![],
            });
        }
        let rank = conditions::rank(r);
        if least.is_none_or(|(best, _)| rank > best) {
            least = Some((rank, r));
        }
    }
    if p.allow_transcoding == Some(false) || !user_may_transcode {
        return None;
    }
    // The first entry the engine can make; mp3, which every player knows, when it can make none.
    let (t, song) = p
        .trans_audio
        .iter()
        .find_map(|t| song_for(t).map(|s| (Some(t), s)))
        .or_else(|| {
            let song = Song {
                codec: "mp3",
                container: "mp3",
                hls: false,
            };
            (!p.trans_audio.is_empty()).then_some((p.trans_audio.first(), song))
        })?;
    let unknown = AudioFacts::default();
    let a = f.audio_info.as_ref().unwrap_or(&unknown);
    let (ch, rate, hz) = p.cond.sound_limits(song.codec, song.container, a, false);
    let asked = [
        Some(p.music_bitrate.unwrap_or(SONG_BITRATE)),
        p.max_bitrate,
        rate.map(i64::from),
    ];
    let bitrate = audio_out::tightest(asked).unwrap_or(SONG_BITRATE);
    let names = conditions::names(least.map_or(0, |l| l.1));
    Some(PlayDecision {
        method: PlayMethod::Transcode,
        video: Vid::Copy,
        audio: Aud::Aac,
        audio_index: f.audio_index,
        max_bitrate: None,
        sound: Some(Sound {
            channels: audio_out::channels(
                a.channels,
                audio_out::tightest([
                    channel_limit(p, t),
                    ch,
                    // mp3 has no more.
                    (song.codec == "mp3").then_some(2),
                ]),
            ),
            bitrate: bitrate.clamp(32_000, 320_000) as u32,
            max_sample_rate: hz,
        }),
        song: Some(song),
        reasons: if names.is_empty() {
            vec!["ContainerNotSupported"]
        } else {
            names
        },
    })
}

/// The method for one source. `None` when the client allows nothing that works.
///
/// Follows Jellyfin's `StreamBuilder`: every direct-play profile is checked for container,
/// codecs and the `CodecProfiles` / `ContainerProfiles` conditions; the failures become
/// `TranscodeReasons`. Failures that still allow copying the picture (audio, container, codec
/// tag) give a remux or an audio-only conversion, anything else re-encodes the video.
pub fn decide(f: &Facts, p: &ClientProfile, user_may_transcode: bool) -> Option<PlayDecision> {
    let heavy = too_heavy(f, p);
    let mk = |method, video, audio, reasons: Vec<&'static str>, max_bitrate| PlayDecision {
        method,
        video,
        audio,
        audio_index: f.audio_index,
        max_bitrate,
        sound: None,
        song: None,
        reasons,
    };
    let src_container = f.containers.first().map(String::as_str).unwrap_or("");
    let container_reasons = p.cond.container(src_container, f.video_info.as_ref());
    // Codec conditions for the stream copied into `container`.
    let video_cond = |container: &str| match (f.video.as_deref(), f.video_info.as_ref()) {
        (Some(c), Some(v)) => p.cond.video(c, container, v),
        _ => 0,
    };
    let audio_cond = |container: &str| match (f.audio.as_deref(), f.audio_info.as_ref()) {
        (Some(c), Some(a)) => p.cond.audio(c, container, a, true),
        _ => 0,
    };
    let bitrate_reason = if heavy {
        conditions::CONTAINER_BITRATE
    } else {
        0
    };
    let mut analysed: Vec<(u32, usize, Reasons)> = Vec::new();
    for (order, e) in p.direct.iter().enumerate() {
        let mut r: Reasons = 0;
        if !container_ok(&e.containers, &f.containers) {
            r |= conditions::CONTAINER_NOT_SUPPORTED;
        }
        if !any_of(&e.video, f.video.as_deref()) {
            r |= conditions::VIDEO_CODEC_NOT_SUPPORTED;
        }
        if f.audio.is_some() && !any_of(&e.audio, f.audio.as_deref()) {
            r |= conditions::AUDIO_CODEC_NOT_SUPPORTED;
        }
        r |= container_reasons | bitrate_reason;
        if r & conditions::VIDEO_CODEC_NOT_SUPPORTED == 0 {
            r |= video_cond(src_container);
        }
        if r & conditions::AUDIO_CODEC_NOT_SUPPORTED == 0 {
            r |= audio_cond(src_container);
        }
        analysed.push((conditions::rank(r), order, r));
    }
    if p.allow_direct_play != Some(false) && analysed.iter().any(|a| a.2 == 0) {
        return Some(mk(
            PlayMethod::DirectPlay,
            Vid::Copy,
            Aud::Copy,
            vec![],
            None,
        ));
    }
    if p.allow_transcoding == Some(false) || !user_may_transcode {
        return None;
    }
    // Jellyfin reports the failures of the least severe profile (highest rank, then first).
    analysed.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let container_known = p
        .direct
        .iter()
        .any(|e| container_ok(&e.containers, &f.containers));
    let failures = analysed
        .iter()
        .find(|a| !container_known || a.2 & conditions::CONTAINER_NOT_SUPPORTED == 0)
        .map_or(0, |a| a.2);
    let reasons = |fallback: &'static str| {
        let n = conditions::names(failures);
        if n.is_empty() { vec![fallback] } else { n }
    };
    let t = p.trans.first()?;
    // The transcoding container (HLS fMP4 here) decides which codec conditions apply to a copy.
    let t_container = t.containers.first().map_or("mp4", String::as_str);
    // A wrong codec tag does not stop a copy: the HLS muxer sets the tag the client wants
    // (Jellyfin lists `VideoCodecTagNotSupported` among the direct-stream reasons).
    let dp_video_ok = analysed
        .iter()
        .any(|a| a.2 & !conditions::DIRECT_STREAM_REASONS == 0);
    let video_ok = dp_video_ok
        || (any_of(&t.video, f.video.as_deref())
            && !heavy
            && video_cond(t_container) & !conditions::DIRECT_STREAM_REASONS == 0);
    // Sound with more channels than the app takes in its stream is not copied into it.
    let fits = f
        .audio_info
        .as_ref()
        .and_then(|a| a.channels)
        .zip(channel_limit(p, Some(t)))
        .is_none_or(|(have, most)| have <= i64::from(most));
    let audio_ok = f.audio.is_none()
        || (any_of(&t.audio, f.audio.as_deref()) && fits && audio_cond(t_container) == 0);
    let sound = sound_of(f, p, Some(t));
    if video_ok && audio_ok && p.allow_direct_stream != Some(false) {
        return Some(mk(
            PlayMethod::DirectStream,
            Vid::Copy,
            Aud::Copy,
            reasons("ContainerNotSupported"),
            None,
        ));
    }
    if video_ok {
        let why = reasons("AudioCodecNotSupported");
        let d = mk(PlayMethod::Transcode, Vid::Copy, Aud::Aac, why, None);
        return Some(PlayDecision {
            sound: Some(sound),
            ..d
        });
    }
    // Only the picture is in the way: sound the app takes stays as it is, unless it is too heavy
    // for the line (Jellyfin's `CanStreamCopyAudio`).
    let weighs = f.audio_info.as_ref().map(|a| {
        let full = audio_out::full_bitrate(audio_out::channels(a.channels, None));
        a.bitrate.unwrap_or(full.into())
    });
    let light = |b: i64| {
        p.max_bitrate
            .is_none_or(|max| b <= i64::from(audio_out::share_of(max)))
    };
    let kept = weighs.or(Some(sound.bitrate.into())).filter(|b| {
        f.audio.is_some() && audio_ok && p.allow_direct_stream != Some(false) && light(*b)
    });
    let d = mk(
        PlayMethod::Transcode,
        Vid::H264,
        if kept.is_some() { Aud::Copy } else { Aud::Aac },
        reasons("VideoCodecNotSupported"),
        Some(video_share(p, kept.unwrap_or(sound.bitrate.into()))),
    );
    Some(PlayDecision {
        sound: kept.is_none().then_some(sound),
        ..d
    })
}

/// What the server and the person allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// ffmpeg is there.
    pub transcoder: bool,
    /// The master switch: pictures may be converted.
    pub switch: bool,
    /// The person may convert.
    pub right: bool,
    /// Dolby Vision profile 5 comes out in its real colours here ([`Core::converts_dv5`]).
    pub dv5: bool,
}

/// The answer for one source of `PlaybackInfo` and why it is this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// `None`: nothing here works for the client.
    pub decision: Option<PlayDecision>,
    /// Stable words, never empty: what the client cannot play as it is, and for a limit or a
    /// conversion that is not kept, what stands in the way. A file that simply plays says
    /// `fits_limit` or `no_limit`.
    pub why: Vec<&'static str>,
}

/// The word of [`Verdict::why`] for a `TranscodeReason` of Jellyfin: the Swiftly API's word where
/// it has one.
fn why_word(jellyfin: &str) -> &'static str {
    match jellyfin {
        "ContainerNotSupported" => "container_unsupported",
        "VideoCodecNotSupported" => "video_codec_unsupported",
        "AudioCodecNotSupported" => "audio_codec_unsupported",
        "SubtitleCodecNotSupported" => "subtitle_burn_in",
        "VideoResolutionNotSupported" => "resolution_too_high",
        "VideoRangeTypeNotSupported" => "hdr_unsupported",
        "ContainerBitrateExceedsLimit" | "VideoBitrateNotSupported" => "bitrate_too_high",
        "SecondaryAudioNotSupported" => "audio_track_selected",
        w if w.starts_with("Audio") => "audio_format_unsupported",
        _ => "video_format_unsupported",
    }
}

/// The method by the client's profile alone. `guess`: a file of unknown weight counts as what such
/// files usually weigh.
fn decide_by_profile(
    src: &SourceView,
    p: &ClientProfile,
    right: bool,
    guess: bool,
) -> Option<PlayDecision> {
    let of = |i| {
        let f = facts(src, i);
        Facts {
            typical: f.typical.filter(|_| guess),
            ..f
        }
    };
    if src.file.kind == FileKind::Audio {
        let ext = src.file.name.rsplit_once('.').map_or("", |(_, e)| e);
        return decide_song(&of(p.audio_index), &ext.to_ascii_lowercase(), p, right);
    }
    // The person's track, unless only the file's default can reach this client.
    src.wished_audio()
        .filter(|_| src.asked_audio(p.audio_index).is_none())
        .and_then(|i| decide(&of(i32::try_from(i).ok()), p, right))
        .or_else(|| decide(&of(p.audio_index), p, right))
}

/// Is this track usual AAC (the kind an encoder here makes, not HE) within `most` bits a second?
fn plain_aac(
    info: Option<&engine_domain::Tier1Info>,
    index: Option<i32>,
    pos: u32,
    most: u32,
) -> bool {
    let track = info.and_then(|i| {
        let mut sound = i
            .streams
            .iter()
            .filter(|s| s.kind == Some(StreamKind::Audio) && !s.is_external);
        match index.and_then(|n| u32::try_from(n).ok()) {
            Some(n) => sound.find(|s| s.idx == n),
            None => sound.nth(pos as usize),
        }
    });
    track.is_some_and(|s| {
        s.codec.as_deref() == Some("aac")
            && s.profile.as_deref() == Some("LC")
            && s.bit_rate.unwrap_or(
                audio_out::full_bitrate(audio_out::channels(s.channels.map(i64::from), None))
                    .into(),
            ) <= i64::from(most)
    })
}

/// The method for one source of `PlaybackInfo`. Without a device profile (or without a transcoder)
/// the answer is Direct Play.
fn decide_source(
    src: &SourceView,
    profile: Option<&ClientProfile>,
    rules: Rules,
) -> Option<PlayDecision> {
    match profile {
        // A DVD folder never plays as it is (several VOBs): always a converted stream, or
        // no answer when conversion is off (the play call then says why).
        _ if !src.disc_parts.is_empty() => {
            let allowed = rules.transcoder
                && rules.switch
                && rules.right
                && profile.is_none_or(|p| p.allow_transcoding != Some(false));
            let audio_index = src
                .asked_audio(profile.and_then(|p| p.audio_index))
                .or_else(|| src.wished_audio())
                .and_then(|i| i32::try_from(i).ok());
            // An app that says nothing about itself: stereo.
            let plain = ClientProfile {
                max_audio_channels: Some(i32::from(audio_out::UNSAID_CHANNELS)),
                ..ClientProfile::default()
            };
            let p = profile.unwrap_or(&plain);
            let sound = sound_of(&facts(src, audio_index), p, p.trans.first());
            allowed.then(|| PlayDecision {
                method: PlayMethod::Transcode,
                video: Vid::H264,
                audio: Aud::Aac,
                audio_index,
                max_bitrate: Some(video_share(p, sound.bitrate.into())),
                sound: Some(sound),
                song: None,
                reasons: vec!["ContainerNotSupported"],
            })
        }
        Some(p) if rules.transcoder => {
            // Master switch off: a video re-encode is never offered (no TranscodingUrl; the client
            // gets NoCompatibleStream), and neither is one that would only come out in wrong
            // colors. Remux and audio-only AAC stay, and so does a music file, which has no picture
            // to encode.
            let picture = rules.switch && (rules.dv5 || !is_dv5(src));
            let best = |guess| {
                decide_by_profile(src, p, rules.right, guess)
                    .filter(|d| picture || d.video == Vid::Copy || src.file.kind == FileKind::Audio)
            };
            // A mere guess about the weight refuses nothing: when the file cannot be converted, it
            // plays as it would without the guess.
            best(true).or_else(|| best(false))
        }
        _ => Some(PlayDecision {
            method: PlayMethod::DirectPlay,
            video: Vid::Copy,
            audio: Aud::Copy,
            audio_index: None,
            max_bitrate: None,
            sound: None,
            song: None,
            reasons: vec![],
        }),
    }
}

/// [`decide_source`] with its reasons. `limit`: the client's limit after every cap, also for a client
/// without a profile.
pub(crate) fn judge(
    src: &SourceView,
    profile: Option<&ClientProfile>,
    limit: Option<i64>,
    rules: Rules,
) -> Verdict {
    let decision = decide_source(src, profile, rules);
    let limit = profile
        .and_then(|p| p.max_bitrate)
        .or(limit)
        .and_then(|l| u64::try_from(l).ok())
        .filter(|l| *l > 0);
    let heavy = limit
        .and_then(|l| conditions::rate_of(src).filter(|r| r.over(l)))
        .map(|r| match r.bps() {
            Some(_) => "bitrate_too_high",
            None => "bitrate_unknown",
        });
    let disc = !src.disc_parts.is_empty();
    // What the client would get if everything were allowed: what is missing from it names what
    // stands in the way.
    let ideal = profile.filter(|_| !disc).map(|p| {
        let open = ClientProfile {
            allow_transcoding: None,
            ..p.clone()
        };
        decide_by_profile(src, &open, true, true)
    });
    let mut why: Vec<&'static str> = Vec::new();
    let mut add = |w: &'static str| {
        if !why.contains(&w) {
            why.push(w);
        }
    };
    let (reasons, kept, picture) = match (&ideal, &decision) {
        (Some(Some(i)), d) => (
            i.reasons.clone(),
            d.as_ref()
                .is_some_and(|d| (d.method, d.video) == (i.method, i.video)),
            i.video != Vid::Copy && src.file.kind != FileKind::Audio,
        ),
        (Some(None), _) => (vec![], false, false),
        (None, d) if disc => (vec!["ContainerNotSupported"], d.is_some(), true),
        (None, _) => (vec![], heavy.is_none(), true),
    };
    for r in &reasons {
        match (why_word(r), heavy) {
            ("bitrate_too_high", Some(w)) => add(w),
            (w, _) => add(w),
        }
    }
    if !kept {
        heavy.into_iter().for_each(&mut add);
        if ideal == Some(None) {
            add("app_takes_no_stream");
        }
        if !rules.transcoder {
            add("no_transcoder");
        }
        if !rules.right {
            add("transcoding_not_allowed");
        }
        match profile {
            None if !disc => add("no_device_profile"),
            Some(p) if p.allow_transcoding == Some(false) => add("app_refuses_transcoding"),
            _ => {}
        }
        if picture && !rules.switch {
            add("transcoding_off");
        }
        if picture && is_dv5(src) && !rules.dv5 {
            add("dolby_vision_unconvertible");
        }
    }
    if why.is_empty() {
        why.push(if limit.is_some() {
            "fits_limit"
        } else {
            "no_limit"
        });
    }
    Verdict { decision, why }
}

/// A transcode request, already typed by the adapter (no free text).
#[derive(Debug, Clone, Default)]
pub struct TranscodeReq {
    pub media_source: Option<Id>,
    pub play_session: String,
    pub video: Option<Vid>,
    pub audio: Option<Aud>,
    pub audio_index: Option<i32>,
    pub max_bitrate: Option<u32>,
    pub max_height: Option<u32>,
    /// The most channels the client takes (`None`: stereo).
    pub max_channels: Option<u8>,
    /// What converted sound may weigh, in bit/s (`None`: what its channels need).
    pub audio_bitrate: Option<u32>,
    /// The highest sample rate the client takes, in Hz.
    pub max_sample_rate: Option<u32>,
    /// Stream index of the subtitle the client asked for; an image subtitle is burned in.
    pub subtitle_index: Option<i32>,
    /// The client cannot draw text subtitles itself (`SubtitleMethod=Encode`, or the Swiftly plan's
    /// burn-in): burn a text track of the file in.
    pub burn_text: bool,
    /// Where the player will begin, in ms, when it says so: ffmpeg starts there at once.
    pub start_ms: Option<u32>,
    /// The quality of a master with several, see `OpenRequest::level`.
    pub level: Option<u32>,
}

impl Verdict {
    /// The word for the admin's list ([`crate::tcswitch::method`]).
    pub fn method_word(&self) -> &'static str {
        use crate::tcswitch::method;
        match &self.decision {
            None => method::REFUSED,
            Some(d) if d.method == PlayMethod::DirectPlay => method::ORIGINAL,
            Some(d) if d.video != Vid::Copy => method::PICTURE_CONVERTED,
            Some(d) if d.audio != Aud::Copy => method::SOUND_CONVERTED,
            Some(_) => method::REPACKED,
        }
    }
}

impl Core {
    fn transcoder(&self) -> Result<&engine_ffmpeg::TranscodeManager> {
        self.inner
            .transcoder
            .as_ref()
            .ok_or_else(|| EngineError::invalid("transcoding", "transcoding is not available"))
    }

    /// The ffmpeg binary, when transcoding is set up (audio transcodes of `Audio/{id}/universal`).
    pub fn ffmpeg_path(&self) -> Option<std::path::PathBuf> {
        self.inner
            .transcoder
            .as_ref()
            .map(|t| t.ffmpeg().to_path_buf())
    }

    /// Can this server convert Dolby Vision profile 5 in its real colours? The ffmpeg of the image can.
    pub fn converts_dv5(&self) -> bool {
        self.inner
            .transcoder
            .as_ref()
            .is_some_and(|t| t.converts_dv5())
    }

    pub fn transcoding_available(&self) -> bool {
        self.inner.transcoder.is_some()
    }

    /// The method per source for `PlaybackInfo`. Without a device profile (or without a
    /// transcoder) the answer is Direct Play, as before. `limit`: what the client may get at most,
    /// also when it sent no profile.
    pub fn decide_play(
        &self,
        s: &Session,
        sources: &[SourceView],
        profile: Option<&ClientProfile>,
        limit: Option<i64>,
    ) -> Vec<Verdict> {
        let rules = Rules {
            transcoder: self.transcoding_available(),
            switch: self.transcoding_enabled(),
            right: s.user.policy.enable_transcoding,
            dv5: sources.iter().any(is_dv5) && self.converts_dv5(),
        };
        sources
            .iter()
            .map(|src| judge(src, profile, limit, rules))
            .collect()
    }

    /// FAST-1: what `prepare` does for a stream that is about to start. Background work yields
    /// (the gate sees a stream start), and the head and tail of the file (container header, cues / moov) are read once so a spun-down or cold disk
    /// is awake and the page cache is warm before the first range request. Bounded and off the
    /// request thread; every error is ignored (it only helps).
    pub(crate) fn warm_source(&self, file: &FileRow) {
        self.note_stream_activity();
        if file.kind != FileKind::Video {
            return;
        }
        let Ok(Some(dir)) = self.r().dirs.get(file.dir_id) else {
            return;
        };
        let Ok(lib) = self.r().libraries.get(dir.library) else {
            return;
        };
        let (path, roots) = (dir.path.join(&file.name), lib.roots.clone());
        let _ = std::thread::Builder::new()
            .name("play-warm".into())
            .spawn(move || {
                if let Ok(opened) = open_inside(&path, &roots, None) {
                    warm_bytes(&opened.file, opened.size);
                }
            });
    }

    /// Builds the keyframe index of a file in the background when it is missing: for a stream that
    /// is cut into parts. A file that plays as it is needs none, and building it can mean to read
    /// the whole film from the disk the film is just starting from.
    pub fn warm_index(&self, file: &FileRow) {
        let Some(t) = self.inner.transcoder.clone() else {
            return;
        };
        if file.kind != FileKind::Video {
            return;
        }
        let Ok(Some(dir)) = self.r().dirs.get(file.dir_id) else {
            return;
        };
        let Ok(lib) = self.r().libraries.get(dir.library) else {
            return;
        };
        if let Ok(opened) = open_inside(&dir.path.join(&file.name), &lib.roots, None) {
            t.warm_index(
                &opened.path,
                opened.size,
                i64::try_from(opened.mtime_ns).unwrap_or(i64::MAX),
                None,
                None,
            );
        }
    }

    /// Does the admin allow HEVC output, and which sort can the GPU encode (`Some(ten_bit)`)?
    fn hevc_choice(&self, t: &engine_ffmpeg::TranscodeManager, src_ten_bit: bool) -> Option<bool> {
        if !self.hevc_allowed() {
            return None;
        }
        let hw = t.hw_info();
        if src_ten_bit && hw.can_hevc_encode(true) {
            Some(true)
        } else if hw.can_hevc_encode(false) {
            Some(false)
        } else {
            None
        }
    }

    /// Opens (or reuses) the transcode session of `r.play_session` for `item`.
    pub fn transcode_open(&self, s: &Session, item: Id, r: &TranscodeReq) -> Result<SessionInfo> {
        self.transcode_open_attrs(s, item, r).map(|(i, _)| i)
    }

    /// Opens a session that is gone (a long pause) again for one of its parts: the place where the
    /// player once began is no place to start ffmpeg at.
    pub fn transcode_reopen(&self, s: &Session, item: Id, r: &TranscodeReq) -> Result<SessionInfo> {
        self.transcode_open_with(s, item, r, false).map(|(i, _)| i)
    }

    /// Like [`Self::transcode_open`], plus the master-line attributes of what the plan makes.
    pub fn transcode_open_attrs(
        &self,
        s: &Session,
        item: Id,
        r: &TranscodeReq,
    ) -> Result<(SessionInfo, engine_ffmpeg::codecs::MasterAttrs)> {
        self.transcode_open_with(s, item, r, true)
    }

    /// `begin`: ffmpeg starts at `start_ms` at once.
    fn transcode_open_with(
        &self,
        s: &Session,
        item: Id,
        r: &TranscodeReq,
        begin: bool,
    ) -> Result<(SessionInfo, engine_ffmpeg::codecs::MasterAttrs)> {
        let opened = self.open_session(s, item, r, begin);
        match &opened {
            Ok(_) => self.note_slot(s, &r.play_session, true),
            Err(EngineError::Busy { .. }) => self.note_slot(s, &r.play_session, false),
            Err(_) => {}
        }
        opened
    }

    fn open_session(
        &self,
        s: &Session,
        item: Id,
        r: &TranscodeReq,
        begin: bool,
    ) -> Result<(SessionInfo, engine_ffmpeg::codecs::MasterAttrs)> {
        // A stream is starting: background jobs yield from now on.
        self.note_stream_activity();
        let t = self.transcoder()?;
        // A file that plays as a level keeps its picture: that is no conversion the right is about.
        if !s.user.policy.enable_transcoding && !r.level.is_some_and(crate::levels::is_file_level) {
            return Err(EngineError::Forbidden);
        }
        let (file, library) = self.resolve_file(s, item, r.media_source)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        if dir.library != library {
            return Err(EngineError::NotFound);
        }
        let lib = self.r().libraries.get(library)?;
        let opened = open_inside(&dir.path.join(&file.name), &lib.roots, None)?;
        let src = self
            .sources_of(&self.visible_film(s, item)?)?
            .into_iter()
            .find(|v| v.file.id == file.id)
            .ok_or(EngineError::NotFound)?;
        let f = facts(&src, r.audio_index);
        // An image subtitle the client asked for is burned in: that forces an H.264 encode.
        let disc = !src.disc_parts.is_empty();
        let burn_sub = r
            .subtitle_index
            .and_then(|i| u32::try_from(i).ok())
            .filter(|_| !disc)
            .and_then(|i| {
                let info = src.info.as_ref()?;
                let st = info
                    .streams
                    .iter()
                    .find(|x| x.idx == i && x.kind == Some(StreamKind::Subtitle))?;
                (crate::subs::sub_kind(st) == crate::subs::SubKind::Image)
                    .then(|| crate::subs::subtitle_position(info, i))
                    .flatten()
            });
        let vstream = src
            .info
            .as_ref()
            .and_then(|i| i.streams.iter().find(|x| x.kind == Some(StreamKind::Video)));
        let src_dv5 = vstream.is_some_and(|v| v.dv_profile == Some(5));
        let src_hdr = vstream.is_some_and(is_hdr_stream);
        let src_ten_bit = f
            .video_info
            .as_ref()
            .and_then(|v| v.bit_depth)
            .is_some_and(|b| b > 8);
        // A text subtitle inside the file (ASS, SRT, ...) is burned in for a client that cannot
        // draw it itself; the fonts attached to the MKV travel with it.
        let ass_pos = (r.burn_text && burn_sub.is_none() && !disc)
            .then(|| {
                let info = src.info.as_ref()?;
                let i = u32::try_from(r.subtitle_index?).ok()?;
                let st = info.streams.iter().find(|x| {
                    x.idx == i && x.kind == Some(StreamKind::Subtitle) && !x.is_external
                })?;
                st.codec
                    .as_deref()
                    .is_some_and(engine_ffmpeg::subs::is_text_codec)
                    .then(|| crate::subs::subtitle_position(info, i))
                    .flatten()
            })
            .flatten();
        let burning = burn_sub.is_some() || ass_pos.is_some();
        // HEVC output only when the admin allows it and the GPU proved the encode.
        let hevc = (r.video == Some(Vid::Hevc))
            .then(|| self.hevc_choice(t, src_ten_bit))
            .flatten();
        // No explicit codec: copy what a browser takes as is, convert the rest. Never "copy by
        // omission" for codecs a browser does not know.
        // A music file (no video stream, or only cover art) streams audio only.
        let audio_only = vstream.is_none_or(|v| {
            matches!(
                v.codec.as_deref(),
                Some("mjpeg" | "png" | "bmp" | "gif" | "webp" | "jpeg")
            )
        }) && src.info.is_some();
        let video = r
            .video
            .map(|v| match v {
                _ if disc => Vid::H264,
                Vid::Hevc if hevc.is_some() => Vid::Hevc,
                Vid::Hevc | Vid::H264 => Vid::H264,
                Vid::Copy if burning => Vid::H264,
                Vid::Copy => Vid::Copy,
            })
            .unwrap_or(if !disc && !burning && f.video.as_deref() == Some("h264") {
                Vid::Copy
            } else {
                Vid::H264
            });
        if !audio_only && matches!(video, Vid::H264 | Vid::Hevc) && !self.transcoding_enabled() {
            return Err(EngineError::invalid(
                "transcoding",
                if disc {
                    crate::tcswitch::DISC_OFF_TEXT
                } else {
                    crate::tcswitch::OFF_TEXT
                },
            ));
        }
        if !audio_only && matches!(video, Vid::H264 | Vid::Hevc) && src_dv5 && !t.converts_dv5() {
            // Profile 5 has no HDR10 base layer: a tone map that does not know it paints it purple
            // and green. Say so instead (a player that supports Dolby Vision plays the file as is).
            return Err(EngineError::invalid("videoRange", DV5_TEXT));
        }
        let src_channels = f.audio_info.as_ref().and_then(|a| a.channels);
        let too_many = src_channels
            .zip(r.max_channels)
            .is_some_and(|(have, most)| have > i64::from(most));
        let src_rate = f.audio_info.as_ref().and_then(|a| a.sample_rate);
        let too_fast = src_rate
            .zip(r.max_sample_rate)
            .is_some_and(|(have, most)| have > i64::from(most));
        let max_bitrate = r.max_bitrate.unwrap_or(DEFAULT_VIDEO_BITRATE as u32);
        // Our own players ask for AAC: a track that is AAC already stays as it is, unless it is too heavy for the line.
        let is_aac = r.level.is_some()
            && !too_many
            && !too_fast
            && vstream.is_some()
            && plain_aac(
                src.info.as_ref(),
                r.audio_index,
                f.audio_pos,
                audio_out::share_of(r.max_bitrate.map_or(i64::MAX, i64::from)),
            );
        let audio = r.audio.filter(|_| !is_aac).unwrap_or(
            if f.audio.as_deref() == Some("aac") && !too_many && !too_fast {
                Aud::Copy
            } else {
                Aud::Aac
            },
        );
        // As large as the bit rate is good for, never larger than the file.
        let max_height = match vstream.map(StreamRow::upright) {
            Some((w, Some(h))) => crate::fit::height_for(max_bitrate, w, Some(h), r.max_height),
            _ => r.max_height,
        };
        let video_mode = match video {
            _ if audio_only => VideoMode::None,
            Vid::Copy => VideoMode::Copy {
                hevc: f.video.as_deref() == Some("hevc"),
            },
            Vid::H264 => VideoMode::H264 {
                max_bitrate,
                max_height,
            },
            Vid::Hevc => VideoMode::Hevc {
                max_bitrate,
                max_height,
                ten_bit: hevc.unwrap_or(false),
            },
        };
        let audio_mode = match audio {
            Aud::Copy => AudioMode::Copy,
            Aud::Aac => {
                let most = r.max_channels.unwrap_or(audio_out::UNSAID_CHANNELS);
                let channels = audio_out::channels(src_channels, Some(most));
                let beside = r.max_bitrate.filter(|_| {
                    matches!(video_mode, VideoMode::H264 { .. } | VideoMode::Hevc { .. })
                });
                AudioMode::Aac {
                    channels,
                    bitrate: audio_out::bitrate(channels, r.audio_bitrate, beside),
                    max_rate: r.max_sample_rate,
                }
            }
        };
        let mut attrs = plan_attrs(
            src.info.as_ref(),
            &video_mode,
            &audio_mode,
            r.audio_index,
            audio_only,
        );
        let sound_have = f.audio_info.as_ref().and_then(|a| a.bitrate);
        let bits = |b: i64| u32::try_from(b).ok();
        if audio_only {
            // A song in a playlist weighs what its sound does, not what a film would.
            attrs.weighs = Some(match audio_mode {
                AudioMode::Aac { bitrate, .. } => bitrate,
                AudioMode::Copy => sound_have
                    .or(f.bitrate)
                    .and_then(bits)
                    .unwrap_or(COPIED_SONG_BITRATE),
            });
        } else if matches!(video_mode, VideoMode::Copy { .. }) {
            // A picture that goes through weighs what it does in the file: its own number, or where
            // the file has none (most mkv) the whole file without the sound that is played.
            let own = f.video_info.as_ref().and_then(|v| v.bitrate);
            let picture = own.or(f.bitrate.map(|b| b - sound_have.unwrap_or(0)));
            let sound = match audio_mode {
                _ if f.audio.is_none() => 0,
                AudioMode::Aac { bitrate, .. } => i64::from(bitrate),
                AudioMode::Copy => sound_have.unwrap_or(0),
            };
            attrs.weighs = picture
                .filter(|b| *b > 0)
                .and_then(|b| bits(b.saturating_add(sound)));
        }
        // Every VOB is opened inside the library roots like a single file; the job gets the
        // opened paths, and the size and time of the whole set (the index cache key).
        let disc_input = if disc {
            let (mut size, mut mtime, mut parts) = (0u64, 0u128, Vec::new());
            for p in &src.disc_parts {
                let o = open_inside(p, &lib.roots, None)?;
                size = size.saturating_add(o.size);
                mtime = mtime.max(o.mtime_ns);
                parts.push(o.path.clone());
            }
            Some(engine_ffmpeg::manager::DiscInput {
                duration: src
                    .info
                    .as_ref()
                    .and_then(|i| i.duration_ms)
                    .map_or(0.0, |ms| ms as f64 / 1000.0),
                parts,
                size,
                mtime_ns: i64::try_from(mtime).unwrap_or(i64::MAX),
            })
        } else {
            None
        };
        let req = OpenRequest {
            level: r.level,
            form: match s.device.app == "Swiftly Web" {
                true => engine_ffmpeg::fmp4::Form::Shown,
                false => engine_ffmpeg::fmp4::Form::Plain,
            },
            disc: disc_input,
            session_id: r.play_session.clone(),
            user: s.user.id.to_string(),
            device: s.device.id.to_string(),
            input: opened.path.clone(),
            size: opened.size,
            mtime_ns: i64::try_from(opened.mtime_ns).unwrap_or(i64::MAX),
            duration: (file.size == opened.size)
                .then(|| src.info.as_ref().and_then(|i| i.duration_ms))
                .flatten()
                .map(|ms| ms as f64 / 1000.0),
            video: video_mode,
            audio: audio_mode,
            audio_pos: f.audio_pos,
            burn_sub,
            burn_size: vstream.and_then(|v| Some((v.width?, v.height?))),
            src_codec: f.video.clone(),
            src_ten_bit,
            src_hdr,
            src_dv5,
            deinterlace: vstream.is_some_and(StreamRow::is_interlaced),
            ass: match (ass_pos, src.info.as_ref()) {
                (Some(sub_pos), Some(info)) => Some(engine_ffmpeg::manager::AssSource {
                    sub_pos,
                    fonts: self.burn_fonts(
                        t,
                        &file,
                        &opened.path,
                        opened.size,
                        opened.mtime_ns,
                        info,
                    ),
                }),
                _ => None,
            },
        };
        let info = match r.start_ms {
            at if !begin => t.reopen(req, at.map(|ms| f64::from(ms) / 1000.0))?,
            Some(ms) => t.open_at(req, f64::from(ms) / 1000.0)?,
            None => t.open(req)?,
        };
        Ok((info, attrs))
    }

    /// Starts waiting for a segment of `item`'s play session. The item must be visible to the
    /// user, and the session must be theirs; busy when too many requests already wait.
    pub fn transcode_begin(
        &self,
        s: &Session,
        item: Id,
        play_session: &str,
        index: i64,
        level: Option<u32>,
    ) -> Result<Waiter> {
        self.visible_film(s, item)?;
        self.transcoder()?
            .begin_level(play_session, &s.user.id.to_string(), index, level)
    }

    /// One non-blocking step of a waiting segment request.
    pub fn transcode_poll(&self, w: &mut Waiter) -> Result<Option<SegmentFile>> {
        self.transcoder()?.poll(w)
    }

    /// Ends every transcode of `user` (token revoked, password changed, account disabled or
    /// deleted, transcoding switched off), so no ffmpeg outlives the right to run it.
    pub(crate) fn kill_transcodes(&self, user: Id) {
        if let Some(t) = self.inner.transcoder.as_ref() {
            t.kill_user(&user.to_string());
        }
    }

    /// Ends the transcodes one device opened (sign-out of that device only).
    pub(crate) fn kill_device_transcodes(&self, user: Id, device: Id) {
        if let Some(t) = self.inner.transcoder.as_ref() {
            t.kill_device(&user.to_string(), &device.to_string());
        }
    }

    /// Playback ping of `play_session`: restarts its idle window.
    pub(crate) fn transcode_ping(&self, s: &Session, play_session: &str) {
        if let Some(t) = self.inner.transcoder.as_ref() {
            t.ping(play_session, &s.user.id.to_string());
        }
    }

    /// The player says whether the film stands: then its conversion rests too.
    pub(crate) fn transcode_paused(&self, s: &Session, play_session: &str, paused: bool) {
        if let Some(t) = self.inner.transcoder.as_ref() {
            t.set_paused(play_session, &s.user.id.to_string(), paused);
        }
    }

    /// The player itself says that it is done with this stream: a late request for a part does not
    /// bring it back.
    pub fn transcode_sign_off(&self, s: &Session, play_session: &str) -> bool {
        self.inner
            .transcoder
            .as_ref()
            .is_some_and(|t| t.end_session_of_player(play_session, &s.user.id.to_string()))
    }

    pub fn transcode_stop(&self, s: &Session, play_session: &str) -> bool {
        self.inner
            .transcoder
            .as_ref()
            .is_some_and(|t| t.kill_session(play_session, &s.user.id.to_string()))
    }
}

/// Bytes read at each end of a file by `prepare` (container header; cues, moov, index).
const WARM_HEAD: u64 = 1 << 20;
const WARM_TAIL: u64 = 2 << 20;

/// Reads the head and the tail of the file once into the page cache. At most 3 MiB.
#[cfg(unix)]
fn warm_bytes(file: &std::fs::File, size: u64) {
    use std::os::unix::fs::FileExt;
    let mut buf = vec![0u8; 256 << 10];
    let mut read_range = |from: u64, to: u64| {
        let mut at = from;
        while at < to {
            let want = usize::try_from((to - at).min(buf.len() as u64)).unwrap_or(buf.len());
            match file.read_at(&mut buf[..want], at) {
                Ok(0) | Err(_) => break,
                Ok(n) => at += n as u64,
            }
        }
    };
    read_range(0, WARM_HEAD.min(size));
    read_range(
        size.saturating_sub(WARM_TAIL).max(WARM_HEAD.min(size)),
        size,
    );
}

#[cfg(not(unix))]
fn warm_bytes(_file: &std::fs::File, _size: u64) {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(kind: StreamKind, idx: u32, codec: &str) -> engine_domain::StreamRow {
        engine_domain::StreamRow {
            idx,
            kind: Some(kind),
            codec: Some(codec.into()),
            ..Default::default()
        }
    }

    fn hevc_pq_file() -> engine_domain::Tier1Info {
        let mut v = stream(StreamKind::Video, 0, "hevc");
        v.profile = Some("Main 10".into());
        v.level = Some(120);
        v.bit_depth = Some(10);
        v.width = Some(1920);
        v.height = Some(1080);
        v.frame_rate = Some(24000.0 / 1001.0);
        v.color_transfer = Some("smpte2084".into());
        let mut a = stream(StreamKind::Audio, 1, "eac3");
        a.is_default = true;
        let aac = stream(StreamKind::Audio, 2, "aac");
        engine_domain::Tier1Info {
            container: "matroska,webm".into(),
            streams: vec![v, a, aac],
            ..Default::default()
        }
    }

    #[test]
    fn usual_aac_is_kept_when_only_the_picture_is_converted() {
        let mut info = hevc_pq_file();
        info.streams[2].profile = Some("LC".into());
        info.streams[2].channels = Some(2);
        info.streams[2].bit_rate = Some(160_000);
        let keeps = |i: &engine_domain::Tier1Info, index, pos, most| {
            plain_aac(Some(i), index, pos, audio_out::share_of(most))
        };
        assert!(keeps(&info, Some(2), 0, 8_000_000) && keeps(&info, None, 1, 8_000_000));
        // The other track, and a line this sound is too heavy for.
        assert!(!keeps(&info, Some(1), 0, 8_000_000) && !keeps(&info, None, 0, 8_000_000));
        assert!(!keeps(&info, Some(2), 0, 600_000) && !keeps(&info, Some(9), 0, 8_000_000));
        // HE-AAC says another name in the playlist than what the server writes.
        info.streams[2].profile = Some("HE-AAC".into());
        assert!(!keeps(&info, Some(2), 0, 8_000_000));
    }

    #[test]
    fn a_phone_clip_is_measured_upright() {
        let mut info = hevc_pq_file();
        info.streams[0].rotation = Some(90);
        let (w, h) = info.streams[0].upright();
        assert_eq!((w, h), (Some(1080), Some(1920)));
        let small = crate::fit::height_for(3_700_000, w, h, None);
        assert_eq!(small, Some(1280), "720 x 1280, not 404 x 720");
        let m = plan_attrs(
            Some(&info),
            &VideoMode::H264 {
                max_bitrate: 3_700_000,
                max_height: small,
            },
            &AudioMode::Copy,
            None,
            false,
        );
        assert!(m.suffix().contains("RESOLUTION=720x1280"), "{}", m.suffix());
    }

    #[test]
    fn master_attrs_of_a_hevc_pq_copy() {
        let info = hevc_pq_file();
        let m = plan_attrs(
            Some(&info),
            &VideoMode::Copy { hevc: true },
            &AudioMode::Copy,
            None,
            false,
        );
        let line = format!(
            "#EXTM3U\n#EXT-X-STREAM-INF:PROGRAM-ID=1,BANDWIDTH=8000000{}\nmain.m3u8\n",
            m.suffix()
        );
        assert_eq!(
            line,
            "#EXTM3U\n#EXT-X-STREAM-INF:PROGRAM-ID=1,BANDWIDTH=8000000,CODECS=\"hvc1.2.4.L120.B0,ec-3\",RESOLUTION=1920x1080,VIDEO-RANGE=PQ,FRAME-RATE=23.976\nmain.m3u8\n"
        );
    }

    #[test]
    fn master_attrs_follow_the_chosen_audio_stream() {
        let info = hevc_pq_file();
        let m = plan_attrs(
            Some(&info),
            &VideoMode::Copy { hevc: true },
            &AudioMode::Copy,
            Some(2),
            false,
        );
        assert_eq!(m.codecs, ["hvc1.2.4.L120.B0", "mp4a.40.2"]);
    }

    #[test]
    fn master_attrs_of_an_h264_encode_are_sdr_and_scaled() {
        let info = hevc_pq_file();
        let m = plan_attrs(
            Some(&info),
            &VideoMode::H264 {
                max_bitrate: 4_000_000,
                max_height: Some(720),
            },
            &AudioMode::Aac {
                channels: 2,
                bitrate: 192_000,
                max_rate: None,
            },
            None,
            false,
        );
        assert_eq!(
            m.suffix(),
            ",CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1280x720,VIDEO-RANGE=SDR,FRAME-RATE=23.976"
        );
    }

    #[test]
    fn master_attrs_of_a_ten_bit_hevc_encode() {
        let info = hevc_pq_file();
        let m = plan_attrs(
            Some(&info),
            &VideoMode::Hevc {
                max_bitrate: 4_000_000,
                max_height: None,
                ten_bit: true,
            },
            &AudioMode::Copy,
            None,
            false,
        );
        assert_eq!(m.codecs, ["hvc1.2.4.L120.B0", "ec-3"]);
    }

    fn f(container: &str, v: &str, a: &str) -> Facts {
        Facts {
            containers: container.split(',').map(str::to_owned).collect(),
            video: Some(v.into()),
            audio: Some(a.into()),
            ..Default::default()
        }
    }

    fn chrome() -> ClientProfile {
        ClientProfile::new(&json!({
            "MaxStreamingBitrate": 120000000,
            "DirectPlayProfiles": [
                {"Container": "mp4,m4v", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac,mp3"},
                {"Container": "webm", "Type": "Video", "VideoCodec": "vp9", "AudioCodec": "opus"}
            ],
            "TranscodingProfiles": [
                {"Container": "mp4", "Type": "Video", "Protocol": "hls", "VideoCodec": "h264", "AudioCodec": "aac"}
            ]
        }))
    }

    #[test]
    fn mp4_h264_aac_plays_directly() {
        let d = decide(
            &f("mov,mp4,m4a,3gp,3g2,mj2", "h264", "aac"),
            &chrome(),
            true,
        );
        assert_eq!(d.map(|d| d.method), Some(PlayMethod::DirectPlay));
    }

    #[test]
    fn mkv_h264_aac_is_a_remux() {
        let d = decide(&f("matroska,webm", "h264", "aac"), &chrome(), true).expect("plan");
        assert_eq!(
            (d.method, d.video, d.audio),
            (PlayMethod::DirectStream, Vid::Copy, Aud::Copy)
        );
    }

    #[test]
    fn mkv_h264_ac3_converts_only_the_audio() {
        let d = decide(&f("matroska,webm", "h264", "ac3"), &chrome(), true).expect("plan");
        assert_eq!(
            (d.method, d.video, d.audio),
            (PlayMethod::Transcode, Vid::Copy, Aud::Aac)
        );
    }

    #[test]
    fn hevc_is_transcoded_to_h264() {
        let d = decide(&f("matroska,webm", "hevc", "aac"), &chrome(), true).expect("plan");
        assert_eq!(
            (d.method, d.video, d.audio),
            (PlayMethod::Transcode, Vid::H264, Aud::Copy)
        );
        assert!(d.max_bitrate.is_some());
    }

    /// The numbers of Jellyfin 10.11 for the same profiles, with its encoder's cap of 128 kbit/s a
    /// channel (`AudioBitrate=384000` for stereo leaves it at 256000).
    #[test]
    fn converted_sound_stays_inside_every_limit_the_app_names() {
        let mut film = f("matroska,webm", "hevc", "truehd");
        film.audio_info = Some(AudioFacts {
            channels: Some(6),
            ..Default::default()
        });
        let app = |more: Value| {
            let mut v = json!({
                "MaxStreamingBitrate": 20_000_000,
                "DirectPlayProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac"}],
                "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                    "VideoCodec": "h264", "AudioCodec": "aac"}],
            });
            for (k, x) in more.as_object().into_iter().flatten() {
                match k.as_str() {
                    "MaxAudioChannels" => v["TranscodingProfiles"][0][k] = x.clone(),
                    _ => v[k] = x.clone(),
                }
            }
            let d = decide(&film, &ClientProfile::new(&v), true).expect("plan");
            let s = d.sound.expect("sound");
            (s.channels, s.bitrate, d.max_bitrate)
        };
        assert_eq!(app(json!({})), (6, 640_000, Some(19_360_000)));
        assert_eq!(
            app(json!({"MaxAudioChannels": "2"})),
            (2, 256_000, Some(19_744_000))
        );
        assert_eq!(
            app(json!({"MaxAudioChannels": 6, "MaxStreamingBitrate": 3_000_000})),
            (6, 448_000, Some(2_552_000))
        );
        assert_eq!(
            app(json!({"MaxStreamingBitrate": 600_000})),
            (6, 128_000, Some(472_000))
        );
        // Picture and sound together keep even a small limit.
        for limit in [420_000, 600_000, 720_000, 1_000_000, 1_500_000, 4_000_000] {
            let (_, sound, picture) = app(json!({"MaxStreamingBitrate": limit}));
            assert_eq!(sound + picture.expect("a limit"), limit);
        }
        let aac = json!([{"Type": "VideoAudio", "Codec": "aac", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "AudioChannels", "Value": "2"},
            {"Condition": "LessThanEqual", "Property": "AudioBitrate", "Value": "160000"}]}]);
        assert_eq!(
            app(json!({ "CodecProfiles": aac })),
            (2, 160_000, Some(19_840_000))
        );
        // Limits of another codec are not the converted sound's.
        let ac3 = json!([{"Type": "VideoAudio", "Codec": "ac3", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "AudioChannels", "Value": "2"}]}]);
        assert_eq!(app(json!({ "CodecProfiles": ac3 })).0, 6);
    }

    #[test]
    fn a_song_entry_names_what_the_engine_makes() {
        let of = |c: &str, a: &str, proto: &str| {
            let v = json!({"TranscodingProfiles": [
                {"Type": "Audio", "Container": c, "AudioCodec": a, "Protocol": proto}]});
            song_for(&ClientProfile::new(&v).trans_audio[0]).map(|s| (s.codec, s.container, s.hls))
        };
        assert_eq!(of("mp3", "mp3", "http"), Some(("mp3", "mp3", false)));
        assert_eq!(of("aac", "aac", "http"), Some(("aac", "aac", false)));
        assert_eq!(of("m4a", "aac", "http"), Some(("aac", "m4a", false)));
        assert_eq!(of("ts", "aac", "hls"), Some(("aac", "mp4", true)));
        assert_eq!(
            of("ogg", "vorbis,opus", "http"),
            Some(("opus", "ogg", false))
        );
        assert_eq!(of("flac", "", "http"), Some(("flac", "flac", false)));
        assert_eq!(of("wma", "wmav2", "http"), None);
        assert_eq!(of("ts", "mp3", "hls"), None);
    }

    #[test]
    fn flags_and_policy_close_the_doors() {
        let mut p = chrome();
        p.allow_direct_play = Some(false);
        let d = decide(&f("mov,mp4", "h264", "aac"), &p, true).expect("plan");
        assert_eq!(d.method, PlayMethod::DirectStream);
        p.allow_direct_stream = Some(false);
        let d = decide(&f("mov,mp4", "h264", "aac"), &p, true).expect("plan");
        assert_eq!(d.method, PlayMethod::Transcode);
        p.allow_transcoding = Some(false);
        assert!(decide(&f("mov,mp4", "h264", "aac"), &p, true).is_none());
        assert!(
            decide(&f("mov,mp4", "h264", "aac"), &chrome(), false)
                .is_some_and(|d| d.method == PlayMethod::DirectPlay)
        );
        assert!(decide(&f("matroska", "h264", "aac"), &chrome(), false).is_none());
    }

    #[test]
    fn bitrate_over_the_limit_forces_a_transcode() {
        let mut p = chrome();
        p.max_bitrate = Some(4_000_000);
        let mut facts = f("mov,mp4", "h264", "aac");
        facts.bitrate = Some(20_000_000);
        let d = decide(&facts, &p, true).expect("plan");
        assert_eq!((d.method, d.video), (PlayMethod::Transcode, Vid::H264));
        assert_eq!(d.max_bitrate, Some(3_744_000));
    }

    // ---- CodecProfiles / ContainerProfiles (Jellyfin StreamBuilder semantics) ----

    /// Masterplan as the NAS engine's probe stores it: HEVC Main 10 level 150 (4K scope), Dolby
    /// Vision profile 8.1, E-AC-3 5.1 twice, 39 subtitle streams.
    fn masterplan() -> Facts {
        Facts {
            containers: vec!["mkv".into()],
            video: Some("hevc".into()),
            audio: Some("eac3".into()),
            bitrate: Some(15_946_854),
            video_info: Some(VideoFacts {
                width: Some(3840),
                height: Some(1920),
                bit_depth: Some(10),
                bitrate: Some(14_666_854),
                profile: Some("Main 10".into()),
                range_type: conditions::range_type(
                    Some("DolbyVision"),
                    Some(8),
                    Some(1),
                    Some(false),
                    None,
                ),
                level: Some(150.0),
                framerate: Some(24.0),
                num_streams: 42,
                num_video: 1,
                num_audio: 2,
                ..Default::default()
            }),
            audio_info: Some(AudioFacts {
                channels: Some(6),
                bitrate: Some(640_000),
                sample_rate: Some(48_000),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// `DeviceProfile.vlc()` of the Swiftly Player: every container without codec limits,
    /// no CodecProfiles, HLS ts h264/aac as transcoding fallback.
    fn swiftly_vlc() -> ClientProfile {
        ClientProfile::new(&json!({
            "MaxStreamingBitrate": 1_000_000_000,
            "DirectPlayProfiles": [
                {"Container": "mkv", "Type": "Video"}, {"Container": "mp4", "Type": "Video"}
            ],
            "TranscodingProfiles": [
                {"Container": "ts", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac",
                 "Context": "Streaming", "Protocol": "hls"}
            ],
            "CodecProfiles": []
        }))
    }

    /// `DeviceProfile.airplay()`: mp4 family only, HEVC with the hvc1/dvh1 tag condition.
    fn swiftly_airplay() -> ClientProfile {
        let dp = |c: &str| {
            json!({"Container": c, "Type": "Video", "VideoCodec": "h264,hevc",
            "AudioCodec": "aac,ac3,eac3,alac,flac,mp3"})
        };
        ClientProfile::new(&json!({
            "MaxStreamingBitrate": 1_000_000_000,
            "DirectPlayProfiles": [dp("mp4"), dp("m4v"), dp("mov")],
            "TranscodingProfiles": [
                {"Container": "mp4", "Type": "Video", "VideoCodec": "h264,hevc",
                 "AudioCodec": "aac,ac3,eac3", "Context": "Streaming", "Protocol": "hls"}
            ],
            "CodecProfiles": [{"Type": "Video", "Codec": "hevc", "Conditions": [
                {"Condition": "EqualsAny", "Property": "VideoCodecTag", "Value": "hvc1|dvh1",
                 "IsRequired": false}]}]
        }))
    }

    fn vlc_with(
        codec_profiles: serde_json::Value,
        container_profiles: serde_json::Value,
    ) -> ClientProfile {
        let mut v = json!({
            "MaxStreamingBitrate": 1_000_000_000,
            "DirectPlayProfiles": [{"Container": "mkv", "Type": "Video"}],
            "TranscodingProfiles": [
                {"Container": "mp4", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac",
                 "Protocol": "hls"}
            ],
        });
        v["CodecProfiles"] = codec_profiles;
        v["ContainerProfiles"] = container_profiles;
        ClientProfile::new(&v)
    }

    fn video_rule(prop: &str, op: &str, value: &str, required: bool) -> serde_json::Value {
        json!([{"Type": "Video", "Codec": "hevc", "Conditions": [
            {"Condition": op, "Property": prop, "Value": value, "IsRequired": required}]}])
    }

    fn verdict(d: Option<PlayDecision>) -> (PlayMethod, Vid, Aud, Vec<&'static str>) {
        let d = d.expect("plan");
        (d.method, d.video, d.audio, d.reasons)
    }

    #[test]
    fn masterplan_plays_directly_with_the_swiftly_vlc_profile() {
        let d = verdict(decide(&masterplan(), &swiftly_vlc(), true));
        assert_eq!(d, (PlayMethod::DirectPlay, Vid::Copy, Aud::Copy, vec![]));
    }

    #[test]
    fn masterplan_is_a_remux_with_the_swiftly_airplay_profile() {
        // mkv is no mp4: container reason only; hevc has no codec tag in mkv (not required).
        let d = verdict(decide(&masterplan(), &swiftly_airplay(), true));
        assert_eq!(
            d,
            (
                PlayMethod::DirectStream,
                Vid::Copy,
                Aud::Copy,
                vec!["ContainerNotSupported"]
            )
        );
    }

    #[test]
    fn hevc_tag_condition_rejects_hev1_for_airplay() {
        let mut f = masterplan();
        f.containers = vec!["mp4".into()];
        // hvc1 in the file: plays as is.
        f.video_info.as_mut().unwrap().codec_tag = Some("hvc1".into());
        assert_eq!(
            verdict(decide(&f, &swiftly_airplay(), true)).0,
            PlayMethod::DirectPlay
        );
        // hev1: no direct play, but the picture is still copied (a reason that allows copying).
        f.video_info.as_mut().unwrap().codec_tag = Some("hev1".into());
        let d = verdict(decide(&f, &swiftly_airplay(), true));
        assert_eq!(
            d,
            (
                PlayMethod::DirectStream,
                Vid::Copy,
                Aud::Copy,
                vec!["VideoCodecTagNotSupported"]
            )
        );
    }

    #[test]
    fn video_level_limit_forces_a_video_transcode() {
        let p = vlc_with(
            video_rule("VideoLevel", "LessThanEqual", "120", true),
            json!([]),
        );
        let d = verdict(decide(&masterplan(), &p, true));
        assert_eq!(
            (d.0, d.1, d.3),
            (
                PlayMethod::Transcode,
                Vid::H264,
                vec!["VideoLevelNotSupported"]
            )
        );
        // Level 120 (4.0) is inside the limit.
        let mut f = masterplan();
        f.video_info.as_mut().unwrap().level = Some(120.0);
        assert_eq!(verdict(decide(&f, &p, true)).0, PlayMethod::DirectPlay);
    }

    #[test]
    fn bit_depth_profile_resolution_and_framerate_conditions() {
        for (prop, op, val, reason) in [
            (
                "VideoBitDepth",
                "LessThanEqual",
                "8",
                "VideoBitDepthNotSupported",
            ),
            (
                "VideoProfile",
                "EqualsAny",
                "main|high",
                "VideoProfileNotSupported",
            ),
            (
                "Width",
                "LessThanEqual",
                "1920",
                "VideoResolutionNotSupported",
            ),
            (
                "Height",
                "LessThanEqual",
                "1080",
                "VideoResolutionNotSupported",
            ),
            (
                "VideoFramerate",
                "LessThanEqual",
                "23.0",
                "VideoFramerateNotSupported",
            ),
            (
                "VideoBitrate",
                "LessThanEqual",
                "10000000",
                "VideoBitrateNotSupported",
            ),
            (
                "VideoRangeType",
                "EqualsAny",
                "SDR|HDR10",
                "VideoRangeTypeNotSupported",
            ),
        ] {
            let p = vlc_with(video_rule(prop, op, val, true), json!([]));
            let d = verdict(decide(&masterplan(), &p, true));
            assert_eq!((d.0, d.3), (PlayMethod::Transcode, vec![reason]), "{prop}");
        }
        // The same limits, but satisfied.
        for (prop, op, val) in [
            ("VideoBitDepth", "LessThanEqual", "10"),
            ("VideoProfile", "EqualsAny", "main 10|high"),
            ("VideoLevel", "EqualsAny", "150|153"),
            ("Width", "GreaterThanEqual", "3840"),
            ("VideoRangeType", "NotEquals", "SDR"),
            ("VideoRangeType", "EqualsAny", "DOVIWithHDR10|HDR10"),
        ] {
            let p = vlc_with(video_rule(prop, op, val, true), json!([]));
            assert_eq!(
                verdict(decide(&masterplan(), &p, true)).0,
                PlayMethod::DirectPlay,
                "{prop}"
            );
        }
    }

    #[test]
    fn unknown_values_pass_unless_required() {
        // The probe stores no RefFrames: IsRequired false passes, true fails.
        let soft = vlc_with(
            video_rule("RefFrames", "LessThanEqual", "4", false),
            json!([]),
        );
        assert_eq!(
            verdict(decide(&masterplan(), &soft, true)).0,
            PlayMethod::DirectPlay
        );
        let hard = vlc_with(
            video_rule("RefFrames", "LessThanEqual", "4", true),
            json!([]),
        );
        let d = verdict(decide(&masterplan(), &hard, true));
        assert_eq!(
            (d.0, d.3),
            (PlayMethod::Transcode, vec!["RefFramesNotSupported"])
        );
    }

    #[test]
    fn hdr10_condition_also_accepts_hdr10_plus() {
        let mut f = masterplan();
        f.video_info.as_mut().unwrap().range_type = Some("HDR10Plus".into());
        let p = vlc_with(
            video_rule("VideoRangeType", "EqualsAny", "SDR|HDR10", true),
            json!([]),
        );
        assert_eq!(verdict(decide(&f, &p, true)).0, PlayMethod::DirectPlay);
    }

    #[test]
    fn apply_conditions_limit_a_profile_to_matching_streams() {
        let rule = |w: &str| {
            json!([{"Type": "Video", "Codec": "hevc",
            "ApplyConditions": [{"Condition": "GreaterThanEqual", "Property": "Width",
                                 "Value": w, "IsRequired": true}],
            "Conditions": [{"Condition": "LessThanEqual", "Property": "VideoLevel",
                            "Value": "120", "IsRequired": true}]}])
        };
        // Applies to 4K only: Masterplan (3840) is hit, a 1080p file is not.
        let p = vlc_with(rule("3840"), json!([]));
        assert_eq!(
            verdict(decide(&masterplan(), &p, true)).0,
            PlayMethod::Transcode
        );
        let mut hd = masterplan();
        hd.video_info.as_mut().unwrap().width = Some(1920);
        assert_eq!(verdict(decide(&hd, &p, true)).0, PlayMethod::DirectPlay);
        // Another codec or container is not touched either.
        let mut other = masterplan();
        other.video = Some("h264".into());
        assert_eq!(verdict(decide(&other, &p, true)).0, PlayMethod::DirectPlay);
    }

    #[test]
    fn container_profile_counts_streams() {
        // 1 video + 2 audio + 39 subtitles: more than a client with 20 can take in this container.
        let cp = json!([{"Type": "Video", "Container": "mkv", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "NumStreams", "Value": "20", "IsRequired": true}]}]);
        let p = vlc_with(json!([]), cp);
        let d = verdict(decide(&masterplan(), &p, true));
        assert_eq!(
            (d.0, d.1, d.3),
            (
                PlayMethod::Transcode,
                Vid::H264,
                vec!["StreamCountExceedsLimit"]
            )
        );
        // The same limit for mp4 only does not touch an mkv.
        let cp = json!([{"Type": "Video", "Container": "mp4", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "NumStreams", "Value": "20", "IsRequired": true}]}]);
        assert_eq!(
            verdict(decide(&masterplan(), &vlc_with(json!([]), cp), true)).0,
            PlayMethod::DirectPlay
        );
    }

    #[test]
    fn audio_channel_limit_converts_only_the_audio() {
        let cp = json!([{"Type": "VideoAudio", "Conditions": [
            {"Condition": "LessThanEqual", "Property": "AudioChannels", "Value": "2", "IsRequired": false}]}]);
        let mut v = json!({
            "DirectPlayProfiles": [{"Container": "mkv", "Type": "Video"}],
            "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": "h264,hevc",
                "AudioCodec": "aac,eac3", "Protocol": "hls"}],
        });
        v["CodecProfiles"] = cp;
        let d = verdict(decide(&masterplan(), &ClientProfile::new(&v), true));
        // Stereo-only client: the 5.1 E-AC-3 would not fit, the picture is copied.
        assert_eq!(
            (d.0, d.1, d.2, d.3),
            (
                PlayMethod::Transcode,
                Vid::Copy,
                Aud::Aac,
                vec!["AudioChannelsNotSupported"]
            )
        );
    }

    #[test]
    fn reason_bits_follow_jellyfin() {
        use conditions::*;
        assert_eq!(
            names(VIDEO_CODEC_TAG | CONTAINER_NOT_SUPPORTED),
            vec!["ContainerNotSupported", "VideoCodecTagNotSupported"]
        );
        // Direct-stream reasons never contain a video codec failure.
        assert_eq!(DIRECT_STREAM_REASONS & VIDEO_CODEC_NOT_SUPPORTED, 0);
        assert_eq!(rank(VIDEO_CODEC_NOT_SUPPORTED), 1);
        assert_eq!(rank(0), 6);
    }
}

#[cfg(test)]
mod tc3_tests {
    use super::*;

    fn stream(transfer: Option<&str>, range: Option<&str>) -> engine_domain::StreamRow {
        engine_domain::StreamRow {
            color_transfer: transfer.map(str::to_owned),
            video_range: range.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn hdr_is_pq_or_hlg_only() {
        assert!(is_hdr_stream(&stream(Some("smpte2084"), None)));
        assert!(is_hdr_stream(&stream(Some("arib-std-b67"), None)));
        assert!(is_hdr_stream(&stream(None, Some("HDR10"))));
        assert!(!is_hdr_stream(&stream(Some("bt709"), Some("SDR"))));
        assert!(!is_hdr_stream(&stream(None, None)));
    }
}
