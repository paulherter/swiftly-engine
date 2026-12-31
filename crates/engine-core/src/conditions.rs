//! Jellyfin's profile conditions (`ConditionProcessor`, `StreamBuilder.GetCompatibility*`):
//! `CodecProfiles` (Video, VideoAudio, Audio) and `ContainerProfiles` of a client `DeviceProfile`
//! checked against what the probe knows about a source. Logic only, written from Jellyfin's
//! documented behaviour: an unknown value passes unless the condition `IsRequired`; a failed
//! condition maps to a `TranscodeReason`.

use engine_domain::{FileKind, StreamKind};
use serde_json::Value;

use crate::library::SourceView;
use crate::transcode::key;

// ---- What a source weighs, for a limit in bit/s ----

/// The rate of a file and how the server knows it. One rule for every decider: the probe's number;
/// where that is missing or cannot be true, size over duration; else unknown, with what such a file
/// usually weighs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    Known(u64),
    Estimated(u64),
    Unknown { typical: u64 },
}

impl Rate {
    /// The number to go by; `None` when it is only a guess.
    pub fn bps(self) -> Option<u64> {
        match self {
            Rate::Known(b) | Rate::Estimated(b) => Some(b),
            Rate::Unknown { .. } => None,
        }
    }

    /// Does the file count as too heavy for `max`? A limit of 0 is none.
    pub fn over(self, max: u64) -> bool {
        let (Rate::Known(b) | Rate::Estimated(b) | Rate::Unknown { typical: b }) = self;
        max > 0 && b > max
    }

    pub fn word(self) -> &'static str {
        match self {
            Rate::Known(_) => "known",
            Rate::Estimated(_) => "estimated",
            Rate::Unknown { .. } => "unknown",
        }
    }
}

/// What a picture of this size usually weighs at most. Films are wider than high, so the width
/// counts too; no size at all counts as 2160p.
fn typical_picture(width: Option<u32>, height: Option<u32>) -> u64 {
    let lines = height
        .into_iter()
        .chain(width.map(|w| w / 16 * 9))
        .max()
        .filter(|l| *l > 0);
    match lines {
        // Coded sizes are a little over the name (1088, 736).
        Some(..=600) => 4_000_000,
        Some(..=740) => 8_000_000,
        Some(..=1100) => 20_000_000,
        _ => 60_000_000,
    }
}

/// What sound usually weighs at most, by codec.
fn typical_sound(codec: Option<&str>) -> u64 {
    match codec {
        Some("mp3" | "aac" | "opus" | "vorbis" | "wmav1" | "wmav2") => 320_000,
        _ => 1_500_000,
    }
}

/// The rate of a source; `None` for what is neither film nor sound (a book has no rate).
pub fn rate_of(src: &SourceView) -> Option<Rate> {
    let sound = match src.file.kind {
        FileKind::Video => false,
        FileKind::Audio => true,
        _ => return None,
    };
    let info = src.info.as_ref();
    // A cue sheet track has the length of its slice and the size of the whole album.
    let estimate = info
        .filter(|_| src.cue.is_none())
        .and_then(|i| u64::try_from(i.duration_ms?).ok())
        .filter(|ms| *ms >= 1000)
        .and_then(|ms| u64::try_from(u128::from(src.file.size) * 8000 / u128::from(ms)).ok())
        // Less than any film or song has: the size or the duration is wrong.
        .filter(|b| *b >= if sound { 6_000 } else { 32_000 });
    let stored = info
        .and_then(|i| u64::try_from(i.bitrate?).ok())
        .filter(|b| *b > 0 && estimate.is_none_or(|e| *b >= e / 2));
    let first = |k| info.and_then(|i| i.streams.iter().find(|s| s.kind == Some(k)));
    Some(match (stored, estimate) {
        (Some(b), _) => Rate::Known(b),
        (None, Some(b)) => Rate::Estimated(b),
        (None, None) if sound => Rate::Unknown {
            typical: typical_sound(first(StreamKind::Audio).and_then(|s| s.codec.as_deref())),
        },
        (None, None) => {
            let v = first(StreamKind::Video);
            Rate::Unknown {
                typical: typical_picture(v.and_then(|v| v.width), v.and_then(|v| v.height)),
            }
        }
    })
}

// ---- TranscodeReason bits (names as Jellyfin sends them in `TranscodeReasons=`) ----

pub type Reasons = u32;
const NAMES: [&str; 27] = [
    "ContainerNotSupported",
    "VideoCodecNotSupported",
    "AudioCodecNotSupported",
    "SubtitleCodecNotSupported",
    "AudioIsExternal",
    "SecondaryAudioNotSupported",
    "VideoProfileNotSupported",
    "VideoLevelNotSupported",
    "VideoResolutionNotSupported",
    "VideoBitDepthNotSupported",
    "VideoFramerateNotSupported",
    "RefFramesNotSupported",
    "AnamorphicVideoNotSupported",
    "InterlacedVideoNotSupported",
    "AudioChannelsNotSupported",
    "AudioProfileNotSupported",
    "AudioSampleRateNotSupported",
    "AudioBitDepthNotSupported",
    "ContainerBitrateExceedsLimit",
    "VideoBitrateNotSupported",
    "AudioBitrateNotSupported",
    "VideoRangeTypeNotSupported",
    "VideoCodecTagNotSupported",
    "StreamCountExceedsLimit",
    "VideoRotationNotSupported",
    "DirectPlayError",
    "UnknownVideoStreamInfo",
];

const fn bit(name: &str) -> Reasons {
    let mut i = 0;
    while i < NAMES.len() {
        let (a, b) = (NAMES[i].as_bytes(), name.as_bytes());
        if a.len() == b.len() {
            let mut j = 0;
            let mut same = true;
            while j < a.len() {
                if a[j] != b[j] {
                    same = false;
                }
                j += 1;
            }
            if same {
                return 1 << i;
            }
        }
        i += 1;
    }
    panic!("unknown reason")
}

pub const CONTAINER_NOT_SUPPORTED: Reasons = bit("ContainerNotSupported");
pub const VIDEO_CODEC_NOT_SUPPORTED: Reasons = bit("VideoCodecNotSupported");
pub const AUDIO_CODEC_NOT_SUPPORTED: Reasons = bit("AudioCodecNotSupported");
pub const CONTAINER_BITRATE: Reasons = bit("ContainerBitrateExceedsLimit");
pub const VIDEO_CODEC_TAG: Reasons = bit("VideoCodecTagNotSupported");
const AUDIO_CODEC_REASONS: Reasons = bit("AudioBitrateNotSupported")
    | bit("AudioChannelsNotSupported")
    | bit("AudioProfileNotSupported")
    | bit("AudioSampleRateNotSupported")
    | bit("SecondaryAudioNotSupported")
    | bit("AudioBitDepthNotSupported")
    | bit("AudioIsExternal");
pub const VIDEO_CODEC_REASONS: Reasons = bit("VideoResolutionNotSupported")
    | bit("AnamorphicVideoNotSupported")
    | bit("InterlacedVideoNotSupported")
    | bit("VideoBitDepthNotSupported")
    | bit("VideoBitrateNotSupported")
    | bit("VideoFramerateNotSupported")
    | bit("VideoLevelNotSupported")
    | bit("RefFramesNotSupported")
    | bit("VideoRangeTypeNotSupported")
    | bit("VideoProfileNotSupported")
    | bit("VideoRotationNotSupported");
/// Failures that still allow copying the picture (remux / audio-only conversion).
pub const DIRECT_STREAM_REASONS: Reasons =
    AUDIO_CODEC_NOT_SUPPORTED | AUDIO_CODEC_REASONS | CONTAINER_NOT_SUPPORTED | VIDEO_CODEC_TAG;
pub const GENERIC_REASONS: Reasons =
    VIDEO_CODEC_NOT_SUPPORTED | AUDIO_CODEC_NOT_SUPPORTED | CONTAINER_NOT_SUPPORTED;

/// `Some(name)` of every set bit, in Jellyfin's order.
pub fn names(r: Reasons) -> Vec<&'static str> {
    NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| r & (1 << i) != 0)
        .map(|(_, n)| *n)
        .collect()
}

/// `GetRank`: 1 for a missing video codec up to 6 when nothing of the ranked groups failed.
pub fn rank(r: Reasons) -> u32 {
    let groups = [
        VIDEO_CODEC_NOT_SUPPORTED,
        VIDEO_CODEC_REASONS,
        AUDIO_CODEC_NOT_SUPPORTED,
        AUDIO_CODEC_REASONS,
        CONTAINER_NOT_SUPPORTED | CONTAINER_BITRATE,
    ];
    for (i, g) in groups.iter().enumerate() {
        if r & g != 0 {
            return i as u32 + 1;
        }
    }
    groups.len() as u32 + 1
}

fn reason_of(prop: &str) -> Reasons {
    match prop {
        "audiobitrate" => bit("AudioBitrateNotSupported"),
        "audiochannels" => bit("AudioChannelsNotSupported"),
        "audioprofile" => bit("AudioProfileNotSupported"),
        "audiosamplerate" => bit("AudioSampleRateNotSupported"),
        "audiobitdepth" => bit("AudioBitDepthNotSupported"),
        "height" | "width" => bit("VideoResolutionNotSupported"),
        "isanamorphic" => bit("AnamorphicVideoNotSupported"),
        "isinterlaced" => bit("InterlacedVideoNotSupported"),
        "issecondaryaudio" => bit("SecondaryAudioNotSupported"),
        "numstreams" => bit("StreamCountExceedsLimit"),
        "refframes" => bit("RefFramesNotSupported"),
        "videobitdepth" => bit("VideoBitDepthNotSupported"),
        "videobitrate" => bit("VideoBitrateNotSupported"),
        "videocodectag" => VIDEO_CODEC_TAG,
        "videoframerate" => bit("VideoFramerateNotSupported"),
        "videolevel" => bit("VideoLevelNotSupported"),
        "videoprofile" => bit("VideoProfileNotSupported"),
        "videorangetype" => bit("VideoRangeTypeNotSupported"),
        "videorotation" => bit("VideoRotationNotSupported"),
        // Jellyfin leaves these without a reason too (TODO there).
        _ => 0,
    }
}

// ---- Conditions ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Equals,
    NotEquals,
    LessThanEqual,
    GreaterThanEqual,
    EqualsAny,
    Other,
}

#[derive(Debug, Clone)]
pub struct Condition {
    prop: String,
    op: Op,
    value: String,
    required: bool,
}

fn conditions(v: &Value, name: &str) -> Vec<Condition> {
    key(v, name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let prop = key(c, "Property")?.as_str()?.to_ascii_lowercase();
            let op = match key(c, "Condition")?.as_str()?.to_ascii_lowercase().as_str() {
                "equals" => Op::Equals,
                "notequals" => Op::NotEquals,
                "lessthanequal" => Op::LessThanEqual,
                "greaterthanequal" => Op::GreaterThanEqual,
                "equalsany" => Op::EqualsAny,
                _ => Op::Other,
            };
            Some(Condition {
                prop,
                op,
                value: key(c, "Value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                // Jellyfin's ProfileCondition defaults to IsRequired = true.
                required: key(c, "IsRequired")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    VideoAudio,
    Audio,
}

fn kind(v: &Value) -> Option<Kind> {
    match key(v, "Type")?.as_str()?.to_ascii_lowercase().as_str() {
        "video" => Some(Kind::Video),
        "videoaudio" => Some(Kind::VideoAudio),
        "audio" => Some(Kind::Audio),
        _ => None,
    }
}

/// `ContainerHelper.ContainsContainer`: an empty list matches everything, `-a,b` is a negative list.
fn contains(profile: &str, input: Option<&str>) -> bool {
    let p = profile.trim();
    if p.is_empty() {
        return true;
    }
    let (neg, p) = match p.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, p),
    };
    let found = input.is_some_and(|i| {
        p.split(',')
            .any(|t| t.trim().eq_ignore_ascii_case(i.trim()))
    });
    found != neg
}

#[derive(Debug, Clone)]
struct CodecProf {
    kind: Kind,
    codec: String,
    container: String,
    conditions: Vec<Condition>,
    apply: Vec<Condition>,
}

#[derive(Debug, Clone)]
struct ContainerProf {
    container: String,
    conditions: Vec<Condition>,
}

/// `CodecProfiles` and `ContainerProfiles` of one device profile.
#[derive(Debug, Clone, Default)]
pub struct Conditions {
    codecs: Vec<CodecProf>,
    containers: Vec<ContainerProf>,
}

/// What the probe says about the video stream (`None` fields are unknown).
#[derive(Debug, Clone, Default)]
pub struct VideoFacts {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bit_depth: Option<i64>,
    pub bitrate: Option<i64>,
    pub profile: Option<String>,
    /// Jellyfin's `VideoRangeType` spelling (`SDR`, `HDR10`, `DOVIWithHDR10` ...).
    pub range_type: Option<String>,
    pub level: Option<f64>,
    pub framerate: Option<f64>,
    pub ref_frames: Option<i64>,
    pub interlaced: Option<bool>,
    pub anamorphic: Option<bool>,
    pub codec_tag: Option<String>,
    pub is_avc: Option<bool>,
    pub rotation: Option<i64>,
    pub num_streams: i64,
    pub num_video: i64,
    pub num_audio: i64,
}

#[derive(Debug, Clone, Default)]
pub struct AudioFacts {
    pub channels: Option<i64>,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bit_depth: Option<i64>,
    pub profile: Option<String>,
    pub secondary: Option<bool>,
}

enum V {
    Int(Option<i64>),
    Num(Option<f64>),
    Str(Option<String>),
    Bool(Option<bool>),
    Range(Option<String>),
    /// Unknown property: Jellyfin's video check passes it.
    Pass,
}

fn video_value(prop: &str, v: &VideoFacts, have_video: bool) -> V {
    match prop {
        "width" => V::Int(v.width),
        "height" => V::Int(v.height),
        "videobitdepth" => V::Int(v.bit_depth),
        "videobitrate" => V::Int(v.bitrate),
        "videoprofile" => V::Str(v.profile.clone()),
        "videorangetype" => V::Range(v.range_type.clone()),
        "videolevel" => V::Num(v.level),
        // Jellyfin: 0 without a video stream, else the reference frame rate or 0.
        "videoframerate" => V::Num(Some(if have_video {
            v.framerate.unwrap_or(0.0)
        } else {
            0.0
        })),
        "refframes" => V::Int(v.ref_frames),
        "isinterlaced" => V::Bool(v.interlaced),
        "isanamorphic" => V::Bool(v.anamorphic),
        "videocodectag" => V::Str(v.codec_tag.clone()),
        "isavc" => V::Bool(v.is_avc),
        "videorotation" => V::Int(v.rotation),
        "numstreams" => V::Int(Some(v.num_streams)),
        "numvideostreams" => V::Int(Some(v.num_video)),
        "numaudiostreams" => V::Int(Some(v.num_audio)),
        // PacketLength, VideoTimestamp: the probe has no value, so only IsRequired decides.
        "packetlength" | "videotimestamp" => V::Int(None),
        _ => V::Pass,
    }
}

fn audio_value(prop: &str, a: &AudioFacts, video: bool) -> V {
    match prop {
        "audiochannels" => V::Int(a.channels),
        "audiobitrate" => V::Int(a.bitrate),
        "audiosamplerate" => V::Int(a.sample_rate),
        "audiobitdepth" => V::Int(a.bit_depth),
        "audioprofile" if video => V::Str(a.profile.clone()),
        "issecondaryaudio" if video => V::Bool(a.secondary),
        _ => V::Pass,
    }
}

/// Jellyfin's `IsConditionSatisfied` for every value type.
fn satisfied(c: &Condition, v: &V) -> bool {
    let unknown = || !c.required;
    match v {
        V::Pass => true,
        V::Int(None) | V::Num(None) | V::Bool(None) | V::Str(None) | V::Range(None) => unknown(),
        V::Str(Some(s)) | V::Range(Some(s)) if s.is_empty() => unknown(),
        V::Int(Some(x)) => num(c, *x as f64),
        V::Num(Some(x)) => num(c, *x),
        V::Bool(Some(x)) => match (c.value.trim().to_ascii_lowercase().as_str(), c.op) {
            ("true", Op::Equals) | ("false", Op::NotEquals) => *x,
            ("false", Op::Equals) | ("true", Op::NotEquals) => !*x,
            _ => false,
        },
        V::Str(Some(s)) => text(c, s),
        V::Range(Some(s)) => {
            // HDR10+ also satisfies a condition that HDR10 satisfies.
            if s.eq_ignore_ascii_case("HDR10Plus") && text(c, "HDR10") {
                return true;
            }
            text(c, s)
        }
    }
}

fn num(c: &Condition, x: f64) -> bool {
    let parse = |t: &str| t.trim().parse::<f64>().ok();
    if c.op == Op::EqualsAny {
        return c.value.split('|').filter_map(parse).any(|e| e == x);
    }
    let Some(e) = parse(&c.value) else {
        return false;
    };
    match c.op {
        Op::Equals => x == e,
        Op::NotEquals => x != e,
        Op::LessThanEqual => x <= e,
        Op::GreaterThanEqual => x >= e,
        // Jellyfin throws on a nonsensical operator; passing is the harmless reading.
        _ => true,
    }
}

fn text(c: &Condition, s: &str) -> bool {
    match c.op {
        Op::EqualsAny => c.value.split('|').any(|e| e.eq_ignore_ascii_case(s)),
        Op::Equals => c.value.eq_ignore_ascii_case(s),
        Op::NotEquals => !c.value.eq_ignore_ascii_case(s),
        _ => true,
    }
}

fn failed(cs: &[Condition], f: impl Fn(&Condition) -> bool) -> Reasons {
    cs.iter()
        .filter(|c| !f(c))
        .fold(0, |r, c| r | reason_of(&c.prop))
}

impl Conditions {
    pub fn new(profile: &Value) -> Self {
        let codecs = key(profile, "CodecProfiles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some(CodecProf {
                    kind: kind(p)?,
                    codec: key(p, "Codec")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    container: key(p, "Container")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    conditions: conditions(p, "Conditions"),
                    apply: conditions(p, "ApplyConditions"),
                })
            })
            .collect();
        let containers = key(profile, "ContainerProfiles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|p| kind(p) == Some(Kind::Video))
            .map(|p| ContainerProf {
                container: key(p, "Container")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                conditions: conditions(p, "Conditions"),
            })
            .collect();
        Conditions { codecs, containers }
    }

    pub fn is_empty(&self) -> bool {
        self.codecs.is_empty() && self.containers.is_empty()
    }

    /// `GetCompatibilityContainer`: the `ContainerProfiles` of `container`.
    pub fn container(&self, container: &str, v: Option<&VideoFacts>) -> Reasons {
        let dflt = VideoFacts::default();
        let vf = v.unwrap_or(&dflt);
        self.containers
            .iter()
            .filter(|p| contains(&p.container, Some(container)))
            .fold(0, |r, p| {
                r | failed(&p.conditions, |c| {
                    satisfied(c, &video_value(&c.prop, vf, v.is_some()))
                })
            })
    }

    /// `GetCompatibilityVideoCodec`: the `Type: Video` `CodecProfiles` that apply to this codec
    /// and container.
    pub fn video(&self, codec: &str, container: &str, v: &VideoFacts) -> Reasons {
        self.codecs
            .iter()
            .filter(|p| {
                p.kind == Kind::Video
                    && contains(&p.container, Some(container))
                    && contains(&p.codec, Some(codec))
                    && p.apply
                        .iter()
                        .all(|c| satisfied(c, &video_value(&c.prop, v, true)))
            })
            .fold(0, |r, p| {
                r | failed(&p.conditions, |c| {
                    satisfied(c, &video_value(&c.prop, v, true))
                })
            })
    }

    /// What the `CodecProfiles` allow converted sound in `codec` to be: channels, bit/s, Hz. `a` is
    /// the sound of the file (`ApplyConditions` are about that).
    pub fn sound_limits(
        &self,
        codec: &str,
        container: &str,
        a: &AudioFacts,
        is_video: bool,
    ) -> (Option<u8>, Option<u32>, Option<u32>) {
        let want = if is_video {
            Kind::VideoAudio
        } else {
            Kind::Audio
        };
        let most = |prop: &str| {
            self.codecs
                .iter()
                .filter(|p| {
                    p.kind == want
                        && contains(&p.container, Some(container))
                        && contains(&p.codec, Some(codec))
                        && p.apply
                            .iter()
                            .all(|c| satisfied(c, &audio_value(&c.prop, a, is_video)))
                })
                .flat_map(|p| &p.conditions)
                .filter(|c| c.prop == prop)
                .filter_map(|c| {
                    let n = |t: &str| t.trim().parse::<u32>().ok();
                    match c.op {
                        Op::LessThanEqual | Op::Equals => n(&c.value),
                        Op::EqualsAny => c.value.split('|').filter_map(n).max(),
                        _ => None,
                    }
                })
                .filter(|n| *n > 0)
                .min()
        };
        (
            most("audiochannels").map(|n| u8::try_from(n).unwrap_or(u8::MAX)),
            most("audiobitrate"),
            most("audiosamplerate"),
        )
    }

    /// `GetCompatibilityAudioCodec`: `VideoAudio` profiles for a video, `Audio` ones for music.
    pub fn audio(&self, codec: &str, container: &str, a: &AudioFacts, is_video: bool) -> Reasons {
        let want = if is_video {
            Kind::VideoAudio
        } else {
            Kind::Audio
        };
        self.codecs
            .iter()
            .filter(|p| {
                p.kind == want
                    && contains(&p.container, Some(container))
                    && contains(&p.codec, Some(codec))
                    && p.apply
                        .iter()
                        .all(|c| satisfied(c, &audio_value(&c.prop, a, is_video)))
            })
            .fold(0, |r, p| {
                r | failed(&p.conditions, |c| {
                    satisfied(c, &audio_value(&c.prop, a, is_video))
                })
            })
    }
}

/// Jellyfin's `VideoRangeType` from what the probe stored.
pub fn range_type(
    range: Option<&str>,
    dv_profile: Option<u32>,
    dv_compat: Option<u32>,
    dv_el: Option<bool>,
    hdr10plus: Option<bool>,
) -> Option<String> {
    let plus = hdr10plus == Some(true);
    if dv_profile.is_some_and(|p| p > 0) {
        let el = dv_el == Some(true);
        let n = match (dv_compat, el, plus) {
            (Some(1), true, true) => "DOVIWithELHDR10Plus",
            (Some(1), false, true) => "DOVIWithHDR10Plus",
            (_, true, _) => "DOVIWithEL",
            (Some(1 | 6), ..) => "DOVIWithHDR10",
            (Some(2), ..) => "DOVIWithSDR",
            (Some(4), ..) => "DOVIWithHLG",
            _ => "DOVI",
        };
        return Some(n.into());
    }
    if plus {
        return Some("HDR10Plus".into());
    }
    match range?.to_ascii_lowercase().as_str() {
        "sdr" => Some("SDR".into()),
        "hdr10" => Some("HDR10".into()),
        "hlg" => Some("HLG".into()),
        "dovi" | "dolbyvision" => Some("DOVI".into()),
        "hdr10plus" => Some("HDR10Plus".into()),
        _ => None,
    }
}
