//! The v1 playback plan (ARCHITECTURE.md 2.7a): play sessions in memory, capability profiles
//! cached by hash, signed media URLs (SECURITY.md 2.9) and the `PlaybackDecider` seam.
//!
//! Only Direct Play is decided today; the transcoder crate installs its own decider later
//! (`Core::with_decider`) and nothing else here changes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use engine_domain::{EngineError, Id, ItemKind, Result, StreamKind, StreamRow, Tier1Info};
use swiftly_proto::v1::play::{Capabilities, PlanSubtitle, PlayMethod, Reason, SubtitleDelivery};

use crate::conditions;
use crate::library::SourceView;
use crate::play::{PlayExtra, ProgressKind, ProgressReport, StreamPlan};
use crate::{Core, Session};

/// A signed URL outlives the runtime by this much (SECURITY.md 2.9).
pub const SIGNED_URL_EXTRA_MS: i64 = 6 * 3600 * 1000;
const MAX_SESSIONS: usize = 10_000;
const MAX_CAPS: usize = 1000;
/// Per user, so one user cannot push another's entries out (the oldest of their own goes first).
const MAX_SESSIONS_PER_USER: usize = 50;
const MAX_CAPS_PER_USER: usize = 20;

/// A use counter and the profiles by id, each with its last-use tick (least recently used goes first).
type CapsCache = (u64, HashMap<(Id, String), (u64, Arc<Capabilities>)>);
/// Used when nothing knows the runtime.
const DEFAULT_RUNTIME_MS: i64 = 4 * 3600 * 1000;

/// One play session, held in memory (it dies with the process, and so do its URLs).
#[derive(Debug, Clone)]
pub struct PlaySession {
    pub id: String,
    pub user: Id,
    /// The device row that asked: revoking it ends the session.
    pub device: Id,
    pub item: Id,
    pub file: Id,
    pub created_at: i64,
    /// The last report of its player (at first: when it was opened).
    pub seen_at: i64,
    pub expires_at: i64,
    /// What the newest plan of this session chose (`None`: prepared, not planned yet).
    pub method: Option<PlayMethod>,
    /// A report said that it plays: its start is told once.
    pub started: bool,
    /// The sound the plan started with when the client asked for none. `None` once it was asked
    /// for one, or once a report named another.
    pub own_audio: Option<u32>,
}

impl PlaySession {
    /// The lowest one makes room for a new session. What was opened and never played goes first (a
    /// minute is left for its first report), then what was silent the longest: never the film that
    /// runs, however long ago it began.
    fn keep_rank(&self, now: i64) -> (bool, i64) {
        let begun = self.started || now - self.created_at < 60_000;
        (begun, self.seen_at)
    }

    /// The method in the words of `/Sessions`, the history and the overview. A film whose sound alone is converted counts
    /// as converted. What needs another player gets the file as it is.
    fn shown_method(&self) -> &'static str {
        match self.method {
            Some(PlayMethod::DirectStream) => "DirectStream",
            Some(PlayMethod::RemuxAudio | PlayMethod::Transcode) => "Transcode",
            _ => "DirectPlay",
        }
    }
}

/// A session and its signature.
#[derive(Debug, Clone)]
pub struct PlayGrant {
    pub session: PlaySession,
    pub sig: String,
}

/// What a decider sees.
pub struct PlanInput<'a> {
    pub caps: &'a Capabilities,
    pub source: &'a SourceView,
    /// Stream index of the audio track the user chose (`None`: the default).
    pub audio_index: Option<u32>,
    /// Stream index of the subtitle the user chose.
    pub subtitle_index: Option<u32>,
    /// The client asked for the subtitle to be burned into the picture.
    pub burn_subtitle: bool,
    /// The master switch `transcoding.enabled`: false forbids every video re-encode.
    pub video_transcode_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub method: PlayMethod,
    pub reasons: Vec<Reason>,
    /// Stream index of the audio track that will actually play (`None`: no audio, or not probed).
    pub audio_index: Option<u32>,
    /// What happens to the chosen subtitle (`None`: none chosen). Filled by
    /// [`Core::decide_plan_sub`], not by the deciders.
    pub subtitle: Option<PlanSubtitle>,
}

/// Decides how a file reaches a player. The seam for the transcoder: a decider that knows
/// ffmpeg returns `DirectStream`, `RemuxAudio` or `Transcode` where this one says `NeedsPlayer`.
pub trait PlaybackDecider: Send + Sync {
    fn decide(&self, input: &PlanInput<'_>) -> Decision;
}

/// Direct Play or "needs another player".
pub struct DirectPlayDecider;

/// ffprobe format names to the words a player lists.
fn container_words(container: &str, ext: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in container.split(',') {
        let w = w.trim().to_ascii_lowercase();
        match w.as_str() {
            // ffprobe names Matroska and WebM alike (`matroska,webm`): the extension tells which.
            "matroska" => out.push("mkv".to_owned()),
            "webm" if container.contains("matroska") && ext != "webm" => {}
            "mov" => {
                out.push("mp4".to_owned());
                out.push("mov".to_owned());
            }
            "" => {}
            _ => out.push(w),
        }
    }
    out
}

/// The audio streams of a file, in file order.
fn audio_streams(info: &Tier1Info) -> Vec<&StreamRow> {
    info.streams
        .iter()
        .filter(|s| s.kind == Some(StreamKind::Audio))
        .collect()
}

fn audio_playable(a: &StreamRow, caps: &Capabilities) -> bool {
    a.codec
        .as_ref()
        .is_some_and(|c| caps.audio_codecs.contains(&c.to_ascii_lowercase()))
}

/// The track a player plays without being told: the flagged default, else the first.
fn default_audio<'a>(audio: &[&'a StreamRow]) -> Option<&'a StreamRow> {
    audio
        .iter()
        .find(|s| s.is_default)
        .or_else(|| audio.first())
        .copied()
}

/// The audio track that will play, decided once for every client: the user's choice; else the
/// track of the person's language (`crate::tracks`), or another main track in that language the
/// client decodes; else the default track when the client decodes it; else the first playable
/// track in the default's language; else any playable track; else the default (then the audio
/// gets converted). `convert`: a track the client does not decode can be converted; without
/// that the person's language never turns a file that plays into one that does not.
fn chosen_audio(
    source: &SourceView,
    info: &Tier1Info,
    caps: &Capabilities,
    want: Option<u32>,
    convert: bool,
) -> Option<u32> {
    let audio = audio_streams(info);
    if let Some(w) = want
        && audio.iter().any(|s| s.idx == w)
    {
        return Some(w);
    }
    if let Some(w) = source
        .wished_audio()
        .and_then(|i| audio.iter().find(|s| s.idx == i))
    {
        if audio_playable(w, caps) {
            return Some(w.idx);
        }
        let twin = audio.iter().find(|s| {
            audio_playable(s, caps)
                && crate::tracks::is_main_audio(s)
                && s.language
                    .as_deref()
                    .zip(w.language.as_deref())
                    .is_some_and(|(a, b)| swiftly_naming::same_language(a, b))
        });
        if let Some(t) = twin {
            return Some(t.idx);
        }
        if convert {
            return Some(w.idx);
        }
    }
    let def = default_audio(&audio)?;
    if audio_playable(def, caps) {
        return Some(def.idx);
    }
    let same_lang = |s: &&&StreamRow| {
        def.language.as_deref().is_some_and(|l| {
            s.language
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(l))
        })
    };
    audio
        .iter()
        .filter(|s| audio_playable(s, caps))
        .find(same_lang)
        .or_else(|| audio.iter().find(|s| audio_playable(s, caps)))
        .map_or(Some(def.idx), |s| Some(s.idx))
}

impl PlaybackDecider for DirectPlayDecider {
    fn decide(&self, i: &PlanInput<'_>) -> Decision {
        self.decide_with(i, false)
    }
}

impl DirectPlayDecider {
    /// `convert`: who asks can convert sound afterwards (the ladder with ffmpeg).
    fn decide_with(&self, i: &PlanInput<'_>, convert: bool) -> Decision {
        // A file nobody knows the weight of counts as too heavy for a limit such files exceed.
        let heavy = i
            .caps
            .max_bitrate
            .and_then(|max| conditions::rate_of(i.source).filter(|r| r.over(max)))
            .map(|r| match r.bps() {
                Some(_) => Reason::BitrateTooHigh,
                None => Reason::BitrateUnknown,
            });
        if !i.source.disc_parts.is_empty() {
            // A DVD folder is several files and plays only through the transcoder.
            return Decision {
                method: PlayMethod::NeedsPlayer,
                reasons: vec![Reason::ContainerUnsupported, Reason::NoTranscoder],
                audio_index: i.audio_index,
                subtitle: None,
            };
        }
        let caps = i.caps;
        let mut reasons = Vec::new();
        let ext = i
            .source
            .file
            .name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let Some(info) = &i.source.info else {
            // Nothing read yet: the extension is all we know.
            reasons.push(Reason::NotProbed);
            let opens = caps.containers.contains(&ext);
            if !opens {
                reasons.push(Reason::ContainerUnsupported);
            }
            reasons.extend(heavy);
            let as_it_is = opens && (heavy.is_none() || !convert);
            if !as_it_is || heavy.is_some() {
                reasons.push(Reason::NoTranscoder);
            }
            return Decision {
                method: if as_it_is {
                    PlayMethod::DirectPlay
                } else {
                    PlayMethod::NeedsPlayer
                },
                reasons,
                audio_index: i.audio_index,
                subtitle: None,
            };
        };
        let words = container_words(&info.container, &ext);
        if !words.iter().any(|w| caps.containers.contains(w)) {
            reasons.push(Reason::ContainerUnsupported);
        }
        let video = info
            .streams
            .iter()
            .find(|s| s.kind == Some(StreamKind::Video));
        if let Some(v) = video {
            if let Some(c) = &v.codec
                && !caps.video_codecs.contains(&c.to_ascii_lowercase())
            {
                reasons.push(Reason::VideoCodecUnsupported);
            }
            if let (Some(max), Some(h)) = (caps.max_height, v.height)
                && h > max
            {
                reasons.push(Reason::ResolutionTooHigh);
            }
            let hdr = v
                .video_range
                .as_deref()
                .is_some_and(|r| !r.eq_ignore_ascii_case("sdr"));
            if (hdr && !caps.hdr) || (v.dv_profile.is_some() && !caps.dv && !caps.hdr) {
                reasons.push(Reason::HdrUnsupported);
            }
        }
        // The track that really plays (the user's, else the person's language, else the file's default
        // unless the browser cannot decode it): only that one has to be playable.
        let audio_index = chosen_audio(i.source, info, caps, i.audio_index, convert);
        if let Some(idx) = audio_index
            && !info
                .streams
                .iter()
                .find(|s| s.idx == idx)
                .is_some_and(|a| audio_playable(a, caps))
        {
            reasons.push(Reason::AudioCodecUnsupported);
        }
        // Only the line is too slow and nobody can convert: the file plays as it is (it may buffer),
        // and the reasons say so.
        let only_heavy = heavy.is_some() && reasons.is_empty() && !convert;
        reasons.extend(heavy);
        if only_heavy {
            reasons.push(Reason::NoTranscoder);
        }
        if reasons.is_empty() || only_heavy {
            Decision {
                method: PlayMethod::DirectPlay,
                reasons,
                audio_index,
                subtitle: None,
            }
        } else {
            reasons.push(Reason::NoTranscoder);
            Decision {
                method: PlayMethod::NeedsPlayer,
                reasons,
                audio_index,
                subtitle: None,
            }
        }
    }
}

/// The browser ladder (ARCHITECTURE.md 2.6): Direct Play, then remux (`DirectStream`), then only
/// the audio converted (`RemuxAudio`), then `Transcode`, else `NeedsPlayer`. The first stage that
/// works wins; every stage carries its reasons.
pub struct LadderDecider {
    /// ffmpeg is there: without it this decider answers like [`DirectPlayDecider`].
    pub transcoder: bool,
}

const VIDEO_BLOCKERS: [Reason; 3] = [
    Reason::VideoCodecUnsupported,
    Reason::ResolutionTooHigh,
    Reason::HdrUnsupported,
];

/// The word of a reason on the wire.
pub fn reason_word(r: Reason) -> &'static str {
    match r {
        Reason::ContainerUnsupported => "container_unsupported",
        Reason::VideoCodecUnsupported => "video_codec_unsupported",
        Reason::AudioCodecUnsupported => "audio_codec_unsupported",
        Reason::ResolutionTooHigh => "resolution_too_high",
        Reason::BitrateTooHigh => "bitrate_too_high",
        Reason::HdrUnsupported => "hdr_unsupported",
        Reason::NoTranscoder => "no_transcoder",
        Reason::TranscodingOff => "transcoding_off",
        Reason::TranscodingNotAllowed => "transcoding_not_allowed",
        Reason::AudioTrackSelected => "audio_track_selected",
        Reason::SubtitleExtraction => "subtitle_extraction",
        Reason::SubtitleBurnIn => "subtitle_burn_in",
        Reason::NotProbed => "not_probed",
        Reason::BitrateUnknown => "bitrate_unknown",
        Reason::DolbyVisionUnconvertible => "dolby_vision_unconvertible",
        Reason::Unknown => "unknown",
    }
}

/// The file is (or counts as) too heavy for the limit.
fn is_heavy(r: &Reason) -> bool {
    matches!(r, Reason::BitrateTooHigh | Reason::BitrateUnknown)
}

/// The chosen subtitle stream, when the request chose one that exists.
fn chosen_subtitle<'a>(i: &PlanInput<'a>) -> Option<&'a StreamRow> {
    let idx = i.subtitle_index?;
    i.source
        .info
        .as_ref()?
        .streams
        .iter()
        .find(|s| s.idx == idx && s.kind == Some(StreamKind::Subtitle))
}

/// The word a client lists for a bitmap codec (`pgs`, `vobsub`, `dvb`).
fn bitmap_word(codec: &str) -> &'static str {
    if codec.contains("pgs") {
        "pgs"
    } else if codec.contains("dvb") {
        "dvb"
    } else {
        "vobsub"
    }
}

/// How a chosen subtitle changes the plan: `None` (client renders it or it is a sidecar file),
/// a remux stage (text to extract) or a burn-in. Burn-in happens when the client asked for it
/// (a track inside the file), when the track is a bitmap the client cannot draw, or when it is
/// text and the client's list of formats has neither the track's own format nor WebVTT. A client
/// that sends no list at all is not judged: it gets the text (the subtitle route).
fn subtitle_need(i: &PlanInput<'_>, st: &StreamRow) -> Option<Reason> {
    subtitle_need_for(i.caps, i.burn_subtitle, st)
}

/// [`subtitle_need`] without a decision around it: what choosing `st` would do for this client.
pub fn subtitle_need_for(
    caps: &Capabilities,
    burn_subtitle: bool,
    st: &StreamRow,
) -> Option<Reason> {
    let codec = st.codec.as_deref().unwrap_or("").to_ascii_lowercase();
    let subs = &caps.subtitles;
    let has = |words: &[&str]| subs.iter().any(|w| words.contains(&w.as_str()));
    if engine_ffmpeg::subs::is_image_codec(&codec) {
        return (burn_subtitle || !has(&[bitmap_word(&codec)])).then_some(Reason::SubtitleBurnIn);
    }
    let text = engine_ffmpeg::subs::is_text_codec(&codec);
    // A sidecar file cannot be burned in (the encoder reads tracks of the video file only).
    if text && burn_subtitle && !st.is_external {
        return Some(Reason::SubtitleBurnIn);
    }
    let native: &[&str] = match codec.as_str() {
        "subrip" | "srt" => &["srt", "subrip"],
        "ass" | "ssa" => &["ass", "ssa"],
        _ => &["vtt", "webvtt"],
    };
    if has(native) {
        return None;
    }
    if text && !subs.is_empty() && !has(&["vtt", "webvtt"]) && !st.is_external {
        return Some(Reason::SubtitleBurnIn);
    }
    Some(Reason::SubtitleExtraction)
}

/// What the plan does with the chosen subtitle, from the decided method.
fn subtitle_outcome(i: &PlanInput<'_>, d: &Decision) -> Option<PlanSubtitle> {
    let st = chosen_subtitle(i)?;
    let codec = st.codec.as_deref().unwrap_or("");
    let bitmap = engine_ffmpeg::subs::is_image_codec(codec);
    let text = engine_ffmpeg::subs::is_text_codec(codec);
    let delivery = if !bitmap && !text || (bitmap && st.is_external) {
        SubtitleDelivery::Unsupported
    } else if subtitle_need(i, st) == Some(Reason::SubtitleBurnIn) {
        if d.method == PlayMethod::Transcode {
            SubtitleDelivery::BurnedIn
        } else {
            SubtitleDelivery::NeedsTranscode
        }
    } else if bitmap {
        // The client draws it, unless the video is converted anyway: a converted stream carries
        // no bitmap track, so the encoder burns it in.
        if d.method == PlayMethod::Transcode {
            SubtitleDelivery::BurnedIn
        } else {
            SubtitleDelivery::Bitmap
        }
    } else {
        SubtitleDelivery::Text
    };
    Some(PlanSubtitle {
        index: st.idx,
        delivery,
        bitmap,
    })
}

/// The track that plays is not the one a plain file starts with: only an HLS stream can map it.
fn audio_switch(i: &PlanInput<'_>, d: &Decision) -> bool {
    let (Some(want), Some(info)) = (d.audio_index, i.source.info.as_ref()) else {
        return false;
    };
    default_audio(&audio_streams(info)).is_some_and(|native| native.idx != want)
}

/// For a person who may not convert: as on a server without a converter, but the reason names the account.
fn decide_without_right(i: &PlanInput<'_>) -> Decision {
    let mut d = LadderDecider { transcoder: false }.decide(i);
    for r in &mut d.reasons {
        if matches!(r, Reason::NoTranscoder | Reason::TranscodingOff) {
            *r = Reason::TranscodingNotAllowed;
        }
    }
    d
}

impl PlaybackDecider for LadderDecider {
    fn decide(&self, i: &PlanInput<'_>) -> Decision {
        if !i.source.disc_parts.is_empty() {
            // A DVD folder always converts (its VOBs are joined into one stream); with the master
            // switch off the client gets the reason (the text names the folder).
            let on = self.transcoder && i.video_transcode_allowed;
            return Decision {
                method: if on {
                    PlayMethod::Transcode
                } else {
                    PlayMethod::NeedsPlayer
                },
                reasons: if on {
                    vec![Reason::ContainerUnsupported]
                } else if self.transcoder {
                    vec![Reason::ContainerUnsupported, Reason::TranscodingOff]
                } else {
                    vec![Reason::ContainerUnsupported, Reason::NoTranscoder]
                },
                audio_index: i.audio_index.or_else(|| i.source.wished_audio()),
                subtitle: None,
            };
        }
        let mut d = DirectPlayDecider.decide_with(i, self.transcoder);
        if !self.transcoder {
            if d.method == PlayMethod::DirectPlay && audio_switch(i, &d) {
                // The plain file would play another track than the one decided.
                d.method = PlayMethod::NeedsPlayer;
                d.reasons.push(Reason::AudioTrackSelected);
                d.reasons.push(Reason::NoTranscoder);
            }
            return d;
        }
        // Why no picture may be converted here (`None`: it may).
        let fixed = if !i.video_transcode_allowed {
            Some(Reason::TranscodingOff)
        } else {
            crate::transcode::is_dv5(i.source).then_some(Reason::DolbyVisionUnconvertible)
        };
        d.reasons.retain(|r| *r != Reason::NoTranscoder);
        let heavy = d.reasons.iter().any(is_heavy);
        if let Some(why) = fixed
            && heavy
        {
            // The limit cannot be kept, and the answer says why. That alone refuses no file the
            // client decodes: it plays as it is (it may buffer), as Jellyfin does.
            if d.reasons
                .iter()
                .all(|r| is_heavy(r) || *r == Reason::NotProbed)
            {
                d.method = PlayMethod::DirectPlay;
            }
            d.reasons.push(why);
        }
        let sub = chosen_subtitle(i).and_then(|st| subtitle_need(i, st));
        if d.method == PlayMethod::DirectPlay {
            if sub == Some(Reason::SubtitleBurnIn) {
                if let Some(why) = fixed {
                    // Burning in needs a re-encode: play the file as it is, without that subtitle.
                    if !d.reasons.contains(&why) {
                        d.reasons.push(why);
                    }
                    return d;
                }
                d.method = PlayMethod::Transcode;
                d.reasons.push(Reason::SubtitleBurnIn);
            } else if sub.is_some() || audio_switch(i, &d) {
                d.method = PlayMethod::DirectStream;
                d.reasons.push(sub.unwrap_or(Reason::AudioTrackSelected));
            }
            return d;
        }
        // A too-high bitrate alone is no reason to refuse when video may not be re-encoded.
        let video_bad =
            d.reasons.iter().any(|r| VIDEO_BLOCKERS.contains(r)) || (heavy && fixed.is_none());
        let audio_bad = d.reasons.contains(&Reason::AudioCodecUnsupported);
        let unprobed = d.reasons.contains(&Reason::NotProbed);
        d.method = if video_bad || unprobed || sub == Some(Reason::SubtitleBurnIn) {
            PlayMethod::Transcode
        } else if audio_bad {
            PlayMethod::RemuxAudio
        } else {
            PlayMethod::DirectStream
        };
        if let Some(r) = sub {
            d.reasons.push(r);
        }
        if d.method == PlayMethod::Transcode
            && let Some(why) = fixed
        {
            // Nothing here may re-encode this picture. The client gets the reason.
            d.method = PlayMethod::NeedsPlayer;
            if !d.reasons.contains(&why) {
                d.reasons.push(why);
            }
        }
        d
    }
}

pub(crate) struct PlanState {
    decider: Arc<dyn PlaybackDecider>,
    sessions: Mutex<HashMap<String, PlaySession>>,
    caps: Mutex<CapsCache>,
    /// The newest play decisions of both APIs, for the admin (`tcswitch`).
    pub(crate) decisions: crate::tcswitch::Decisions,
    key: [u8; 32],
}

impl PlanState {
    /// Play sessions and their signing key live in memory only: a restart ends every signed URL.
    /// The key is derived from the master key when there is one, else 32 fresh OS-random bytes
    /// per start.
    pub(crate) fn new() -> Self {
        let mut seed = [0u8; 32];
        {
            use rand::TryRngCore;
            if rand::rngs::OsRng.try_fill_bytes(&mut seed).is_err() {
                seed = rand::random();
            }
        }
        PlanState {
            decider: Arc::new(DirectPlayDecider),
            sessions: Mutex::new(HashMap::new()),
            caps: Mutex::new((0, HashMap::new())),
            decisions: Mutex::default(),
            key: blake3::derive_key("swiftly-engine play-url v1", &seed),
        }
    }

    pub(crate) fn set_master_key(&mut self, master: &[u8]) {
        self.key = blake3::derive_key("swiftly-engine play-url v1", master);
    }

    pub(crate) fn set_decider(&mut self, d: Arc<dyn PlaybackDecider>) {
        self.decider = d;
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, PlaySession>> {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A device was revoked: its sessions (and with them its signed URLs) are gone.
    pub(crate) fn drop_devices(&self, ids: &[Id]) {
        self.sessions().retain(|_, s| !ids.contains(&s.device));
    }

    fn sign(&self, id: &str, expires_at: i64) -> blake3::Hash {
        let mut h = blake3::Hasher::new_keyed(&self.key);
        h.update(id.as_bytes());
        h.update(&expires_at.to_le_bytes());
        h.finalize()
    }
}

fn b64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..=c.len() {
            out.push(char::from(A[((n >> (18 - 6 * k)) & 63) as usize]));
        }
    }
    out
}

fn from_b64url(text: &str) -> Option<[u8; 32]> {
    if text.len() != 43 {
        return None;
    }
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut out = Vec::with_capacity(32);
    for ch in text.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    // The last character carries 4 spare bits: only the canonical encoding is accepted, so one
    // signature has exactly one text form.
    if acc & ((1 << bits) - 1) != 0 {
        return None;
    }
    out.try_into().ok()
}

impl Core {
    /// Stores a capability profile and returns its id (the blake3 of its normalised JSON).
    pub fn register_capabilities(&self, user: Id, caps: Capabilities) -> String {
        let caps = caps.normalised();
        let json = serde_json::to_vec(&caps).unwrap_or_default();
        let id = blake3::hash(&json).to_hex().as_str()[..32].to_owned();
        let mut c = self
            .inner
            .plans
            .caps
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        c.0 += 1;
        let tick = c.0;
        let key = (user, id.clone());
        if !c.1.contains_key(&key) {
            let own = c.1.keys().filter(|k| k.0 == user).count();
            let victim = if own >= MAX_CAPS_PER_USER {
                c.1.iter()
                    .filter(|(k, _)| k.0 == user)
                    .min_by_key(|(_, v)| v.0)
                    .map(|(k, _)| k.clone())
            } else if c.1.len() >= MAX_CAPS {
                c.1.iter().min_by_key(|(_, v)| v.0).map(|(k, _)| k.clone())
            } else {
                None
            };
            if let Some(v) = victim {
                c.1.remove(&v);
            }
        }
        c.1.insert(key, (tick, Arc::new(caps)));
        id
    }

    /// An unknown id (after a restart) is `CapabilitiesUnknown`: the client sends the profile again.
    pub fn capabilities(&self, user: Id, id: &str) -> Result<Arc<Capabilities>> {
        let mut c = self
            .inner
            .plans
            .caps
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        c.0 += 1;
        let tick = c.0;
        match c.1.get_mut(&(user, id.to_owned())) {
            Some(e) => {
                e.0 = tick;
                Ok(Arc::clone(&e.1))
            }
            None => Err(EngineError::CapabilitiesUnknown),
        }
    }

    /// Starts a play session for a file the user may play, in memory, and signs it.
    pub fn prepare_play(&self, s: &Session, item: Id, file: Option<Id>) -> Result<PlayGrant> {
        self.prepare_play_limited(s, item, file, None)
    }

    /// [`Self::prepare_play`] for a client with a bitrate limit (bit/s): with no explicit file an
    /// item with several files plays the one that fits the limit.
    pub fn prepare_play_limited(
        &self,
        s: &Session,
        item: Id,
        file: Option<Id>,
        max_bps: Option<u64>,
    ) -> Result<PlayGrant> {
        let row = self.visible_row(s, item)?;
        if !matches!(
            row.kind,
            ItemKind::Movie
                | ItemKind::Episode
                | ItemKind::Video
                | ItemKind::Track
                | ItemKind::Extra
                | ItemKind::AudioBook
                | ItemKind::Book
        ) {
            return Err(EngineError::invalid("itemId", "not a playable item"));
        }
        self.require_playback(s)?;
        // An e-book "plays" by handing out the whole file, so it needs the download right on every
        // route that signs one (books/play, playback/prepare, playback/plan).
        if row.kind == ItemKind::Book && !s.user.policy.enable_content_downloading {
            return Err(EngineError::Forbidden);
        }
        let source = self.pick_source_for(&row, file, max_bps)?;
        let now = self.now();
        let runtime = row
            .runtime_ms
            .or_else(|| source.info.as_ref().and_then(|i| i.duration_ms))
            .filter(|r| *r > 0)
            .unwrap_or(DEFAULT_RUNTIME_MS);
        let session = PlaySession {
            id: engine_auth::fresh_id().to_string(),
            user: s.user.id,
            device: s.device.id,
            item,
            file: source.file.id,
            created_at: now,
            seen_at: now,
            expires_at: now + runtime + SIGNED_URL_EXTRA_MS,
            method: None,
            started: false,
            own_audio: None,
        };
        let sig = self.store_session(session.clone(), now);
        self.warm_source(&source.file);
        // SEC-10: a revoke deletes the device first and drops its sessions after. If the device is
        // gone now, this session landed after that drop and must not live.
        if !self.session_alive(s) {
            self.inner.plans.sessions().remove(&session.id);
            return Err(EngineError::Unauthenticated);
        }
        Ok(PlayGrant { session, sig })
    }

    pub(crate) fn pick_source(
        &self,
        row: &engine_domain::ItemRow,
        file: Option<Id>,
    ) -> Result<SourceView> {
        self.pick_source_for(row, file, None)
    }

    /// Like [`Self::pick_source`], and with no explicit file under a low `max_bps` the file of
    /// the item that fits the limit (WP-U4), see [`fitting_index`].
    pub(crate) fn pick_source_for(
        &self,
        row: &engine_domain::ItemRow,
        file: Option<Id>,
        max_bps: Option<u64>,
    ) -> Result<SourceView> {
        let mut sources = self.sources_of(row)?;
        match file {
            Some(id) => sources.into_iter().find(|v| v.file.id == id),
            None => {
                self.order_for_limit(&mut sources, max_bps);
                sources.into_iter().next()
            }
        }
        .ok_or(EngineError::NotFound)
    }

    /// Puts the file that fits a low bitrate limit first (WP-U4). Nothing moves without a limit,
    /// with one file, when the first file already fits, or when the first file has a ready
    /// pre-made copy for this limit (that copy wins over a second file). The parts of a film
    /// (`cd1`, `cd2`) are no alternatives: they stay in part order, whatever the limit.
    pub fn order_for_limit(&self, sources: &mut [SourceView], max_bps: Option<u64>) {
        let Some(max) = max_bps.filter(|m| *m > 0) else {
            return;
        };
        if sources.len() < 2 || crate::library::are_parts(sources) {
            return;
        }
        let kbps = u32::try_from(max / 1000).unwrap_or(u32::MAX);
        if self.optimized_for_plan(sources[0].file.id, Some(kbps)) {
            return;
        }
        let rates: Vec<Option<u64>> = sources.iter().map(source_bps).collect();
        let i = fitting_index(&rates, max);
        if i > 0 {
            sources[..=i].rotate_right(1);
        }
    }

    fn store_session(&self, session: PlaySession, now: i64) -> String {
        let sig = b64url(
            self.inner
                .plans
                .sign(&session.id, session.expires_at)
                .as_bytes(),
        );
        let mut m = self.inner.plans.sessions();
        let user = session.user;
        if m.values().filter(|s| s.user == user).count() >= MAX_SESSIONS_PER_USER
            && let Some(old) = m
                .values()
                .filter(|s| s.user == user)
                .min_by_key(|s| s.keep_rank(now))
                .map(|s| s.id.clone())
        {
            m.remove(&old);
        }
        if m.len() >= MAX_SESSIONS {
            m.retain(|_, s| s.expires_at > now);
            if m.len() >= MAX_SESSIONS
                && let Some(old) = m
                    .values()
                    .min_by_key(|s| s.keep_rank(now))
                    .map(|s| s.id.clone())
            {
                m.remove(&old);
            }
        }
        m.insert(session.id.clone(), session);
        sig
    }

    /// The session of this device, or `NotFound` (another device's id is not revealed).
    pub fn play_session(&self, s: &Session, id: &str) -> Result<PlaySession> {
        self.inner
            .plans
            .sessions()
            .get(id)
            .filter(|p| p.device == s.device.id && p.user == s.user.id)
            .cloned()
            .ok_or(EngineError::NotFound)
    }

    /// The session's grant again (same signature), for a plan on a prepared session.
    pub fn grant_of(&self, s: &Session, id: &str) -> Result<PlayGrant> {
        let session = self.play_session(s, id)?;
        let sig = b64url(
            self.inner
                .plans
                .sign(&session.id, session.expires_at)
                .as_bytes(),
        );
        Ok(PlayGrant { session, sig })
    }

    /// Remembers what a plan chose for the session, so that a report says how the film really plays.
    /// `own_audio`: the sound it starts with when the client asked for none.
    pub fn note_plan(&self, id: &str, method: PlayMethod, own_audio: Option<u32>) {
        if let Some(p) = self.inner.plans.sessions().get_mut(id) {
            p.method = Some(method);
            p.own_audio = own_audio;
        }
    }

    /// True while a session still plays the sound its plan picked: players name it in every
    /// report, and that is no choice of the person.
    fn sound_by_itself(&self, id: &str, heard: Option<i32>) -> bool {
        let Some(heard) = heard.and_then(|i| u32::try_from(i).ok()) else {
            return false;
        };
        let mut sessions = self.inner.plans.sessions();
        let Some(p) = sessions.get_mut(id) else {
            return false;
        };
        if p.own_audio != Some(heard) {
            p.own_audio = None;
        }
        p.own_audio.is_some()
    }

    /// Remembers a plan for the admin's list ([`Core::note_decision`]). `premade`: it is served from a
    /// copy that was made before; `limit` as the plan was decided with.
    pub fn note_planned(
        &self,
        s: &Session,
        session: &PlaySession,
        (d, source): (&Decision, &SourceView),
        premade: bool,
        limit_asked: Option<u64>,
        limit: Option<u64>,
    ) {
        use crate::tcswitch::{Decided, method};
        let mut reasons: Vec<&'static str> = d.reasons.iter().map(|r| reason_word(*r)).collect();
        if reasons.is_empty() {
            reasons.push(if limit.is_some_and(|l| l > 0) {
                "fits_limit"
            } else {
                "no_limit"
            });
        }
        let how = match d.method {
            _ if premade => method::PREMADE,
            PlayMethod::DirectPlay => method::ORIGINAL,
            PlayMethod::DirectStream => method::REPACKED,
            PlayMethod::RemuxAudio => method::SOUND_CONVERTED,
            PlayMethod::Transcode => method::PICTURE_CONVERTED,
            PlayMethod::NeedsPlayer | PlayMethod::Unknown => method::REFUSED,
        };
        self.note_decision(
            s,
            Decided {
                api: "swiftly",
                play_session: &session.id,
                item: session.item,
                source,
                method: how,
                limit_asked,
                limit,
                reasons,
                conversion_on: self.transcoding_enabled(),
            },
        );
    }

    /// Decides the method for the session's file.
    pub fn decide_plan(
        &self,
        session: &PlaySession,
        s: &Session,
        caps: &Capabilities,
    ) -> Result<(Decision, SourceView)> {
        self.decide_plan_with(session, s, caps, None, None)
    }

    /// Like [`Core::decide_plan`], with the audio track and subtitle the user chose.
    pub fn decide_plan_with(
        &self,
        session: &PlaySession,
        s: &Session,
        caps: &Capabilities,
        audio_index: Option<u32>,
        subtitle_index: Option<u32>,
    ) -> Result<(Decision, SourceView)> {
        self.decide_plan_sub(session, s, caps, audio_index, subtitle_index, false)
    }

    /// Like [`Core::decide_plan_with`]; `burn_subtitle` asks for the chosen subtitle to be burned
    /// into the picture. The decision carries what happens to the subtitle.
    pub fn decide_plan_sub(
        &self,
        session: &PlaySession,
        s: &Session,
        caps: &Capabilities,
        audio_index: Option<u32>,
        subtitle_index: Option<u32>,
        burn_subtitle: bool,
    ) -> Result<(Decision, SourceView)> {
        let row = self.visible_row(s, session.item)?;
        let mut source = self.pick_source(&row, Some(session.file))?;
        self.add_wish(s, &row, std::slice::from_mut(&mut source))?;
        // Another track than the file's own needs the converter. Who may not use it hears the
        // file's default instead of an error.
        if self.transcoding_available() && !s.user.policy.enable_transcoding {
            source.wish = source.wish.map(|w| Arc::new((*w).clone().without_audio()));
        }
        let input = PlanInput {
            caps,
            source: &source,
            audio_index,
            subtitle_index,
            burn_subtitle,
            video_transcode_allowed: self.transcoding_enabled(),
        };
        // The stream itself refuses this person, so the plan must not promise one.
        let mut d = if self.transcoding_available() && !s.user.policy.enable_transcoding {
            decide_without_right(&input)
        } else {
            self.inner.plans.decider.decide(&input)
        };
        d.subtitle = subtitle_outcome(&input, &d);
        Ok((d, source))
    }

    /// Opens the file behind a signed URL. Order (SECURITY.md 2.9): session exists, not expired,
    /// signature (constant time), owner still enabled, then the usual item and file checks.
    /// Every failure before the file is `Unauthenticated`.
    pub fn open_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        range: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<StreamPlan> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        if session.method == Some(PlayMethod::Transcode) {
            self.note_original_taken(&s, session.item);
        }
        self.stream(&s, session.item, Some(session.file), range, if_none_match)
    }

    /// `GET /play/{id}/subs/{index}.vtt?sig=`: a subtitle of the session's own file, as WebVTT.
    /// `start_ms` is where a track that is not extracted yet is read (see [`Core::subtitle_at`]).
    pub fn subtitle_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        index: u32,
        start_ms: Option<u64>,
    ) -> Result<crate::subs::SubText> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        self.subtitle_at(&s, session.item, Some(session.file), index, start_ms)
    }

    /// A signed play address is asked for, not surely from home: only while its person may be there. An unknown
    /// session is left to the check of the signature.
    pub fn authorize_play_from(&self, play_session_id: &str, place: crate::Place) -> Result<()> {
        let owner = self
            .inner
            .plans
            .sessions()
            .get(play_session_id)
            .map(|p| p.user);
        match owner
            .map(|id| self.r().users.get(id))
            .transpose()?
            .flatten()
        {
            Some(u) => self.may_be_at(&u, place),
            None => Ok(()),
        }
    }

    pub(crate) fn verify_signed(
        &self,
        play_session_id: &str,
        sig: &str,
    ) -> Result<(PlaySession, Session)> {
        let session = self
            .inner
            .plans
            .sessions()
            .get(play_session_id)
            .cloned()
            .ok_or(EngineError::Unauthenticated)?;
        let given = from_b64url(sig).ok_or(EngineError::Unauthenticated)?;
        let want = self.inner.plans.sign(&session.id, session.expires_at);
        // `Hash` equality is constant time.
        if blake3::Hash::from_bytes(given) != want {
            return Err(EngineError::Unauthenticated);
        }
        if self.now() >= session.expires_at {
            self.inner.plans.sessions().remove(&session.id);
            return Err(EngineError::Unauthenticated);
        }
        let user = self
            .r()
            .users
            .get(session.user)?
            .filter(|u| !u.policy.is_disabled)
            .ok_or(EngineError::Unauthenticated)?;
        let device = engine_domain::Device {
            id: session.device,
            user_id: user.id,
            device_id: String::new(),
            name: String::new(),
            app: String::new(),
            app_version: String::new(),
            token_hash: String::new(),
            created_at: session.created_at,
            last_seen_at: session.created_at,
            last_ip: None,
            pin_login: false,
        };
        let s = Session { user, device };
        // Every signed address of the session, not only the file: the right and the hours of now.
        self.require_playback(&s)?;
        Ok((session, s))
    }

    /// True once per play session: these clients send no start of their own, the first report that
    /// something plays is it.
    fn begins_now(&self, id: &str) -> bool {
        self.inner
            .plans
            .sessions()
            .get_mut(id)
            .is_some_and(|p| !std::mem::replace(&mut p.started, true))
    }

    /// `POST /playback/{id}/progress|stop`: the report goes through the normal progress path.
    pub fn report_play(
        &self,
        s: &Session,
        play_session_id: &str,
        kind: ProgressKind,
        position_ms: i64,
        extra: PlayExtra,
    ) -> Result<()> {
        let p = self.play_session(s, play_session_id)?;
        if let Some(live) = self.inner.plans.sessions().get_mut(&p.id) {
            live.seen_at = self.now();
        }
        let extra = PlayExtra {
            begins: kind == ProgressKind::Progress && !extra.paused && self.begins_now(&p.id),
            sound_by_itself: self.sound_by_itself(&p.id, extra.audio_index),
            media_source: Some(p.file),
            play_session_id: Some(p.id.clone()),
            opened_at: Some(p.created_at),
            can_seek: true,
            method: extra.method.or_else(|| Some(p.shown_method().to_owned())),
            ..extra
        };
        self.report_progress_ex(
            s,
            ProgressReport {
                kind,
                item: p.item,
                position_ms: Some(position_ms),
            },
            extra,
        )?;
        if kind == ProgressKind::Stop {
            self.inner.plans.sessions().remove(&p.id);
            // Like Jellyfin's ReportPlaybackStopped: the encode of a stopped session ends too.
            self.transcode_stop(s, &p.id);
        }
        Ok(())
    }
}

/// Bit rate of one file in bit/s: the probed one, else size over duration ([`conditions::rate_of`]).
pub(crate) fn source_bps(v: &SourceView) -> Option<u64> {
    conditions::rate_of(v).and_then(conditions::Rate::bps)
}

/// Which of an item's files plays under a limit of `max` bit/s: the first one when it fits (what
/// plays today), else the fitting file with the highest rate; the first one when none fits or
/// the rates are unknown (a file without a known rate is never picked for fitting).
pub fn fitting_index(rates: &[Option<u64>], max: u64) -> usize {
    if rates.first().copied().flatten().is_some_and(|r| r <= max) {
        return 0;
    }
    rates
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.filter(|r| *r <= max).map(|r| (r, i)))
        .max_by_key(|(r, i)| (*r, std::cmp::Reverse(*i)))
        .map_or(0, |(_, i)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_round_trips() {
        let bytes: [u8; 32] = std::array::from_fn(|i| (i * 8 + 3) as u8);
        let text = b64url(&bytes);
        assert_eq!(text.len(), 43);
        assert_eq!(from_b64url(&text), Some(bytes));
        assert_eq!(from_b64url("short"), None);
        assert_eq!(from_b64url(&"!".repeat(43)), None);
    }

    const BIG: Option<u64> = Some(10_900_000);
    const SMALL: Option<u64> = Some(2_500_000);

    #[test]
    fn pick_source_keeps_the_first_file_when_it_fits() {
        assert_eq!(fitting_index(&[BIG, SMALL], 1_000_000_000), 0);
        assert_eq!(fitting_index(&[SMALL, BIG], 3_000_000), 0);
    }

    #[test]
    fn pick_source_takes_the_smaller_file_under_a_low_limit() {
        assert_eq!(fitting_index(&[BIG, SMALL], 3_000_000), 1);
        // The highest rate that still fits wins.
        assert_eq!(
            fitting_index(
                &[Some(30_000_000), Some(1_000_000), Some(2_500_000)],
                3_000_000
            ),
            2
        );
    }

    #[test]
    fn pick_source_falls_back_to_the_first_file() {
        assert_eq!(fitting_index(&[BIG, SMALL], 1_000_000), 0, "none fits");
        assert_eq!(fitting_index(&[BIG, None], 3_000_000), 0, "unknown rate");
        assert_eq!(fitting_index(&[], 3_000_000), 0);
    }
}

#[cfg(test)]
mod matrix;

#[cfg(test)]
mod ladder_tests {
    use super::*;
    use engine_domain::{FileKind, FileRow, StreamRow, Tier1Info};

    fn stream(idx: u32, kind: StreamKind, codec: &str) -> StreamRow {
        StreamRow {
            idx,
            kind: Some(kind),
            codec: Some(codec.into()),
            ..StreamRow::default()
        }
    }

    fn source(container: &str, video: &str, audio: &str, extra: Vec<StreamRow>) -> SourceView {
        let mut streams = vec![
            stream(0, StreamKind::Video, video),
            stream(1, StreamKind::Audio, audio),
        ];
        streams.extend(extra);
        SourceView {
            file: FileRow {
                id: Id::from_bytes([0u8; 16]),
                dir_id: Id::from_bytes([0u8; 16]),
                name: "x.mkv".into(),
                size: 1,
                mtime_ns: 1,
                kind: FileKind::Video,
                item_id: None,
                part_no: None,
                version_label: None,
                probe_tier: 1,
                missing_since: None,
                unreadable_since: None,
                inode: None,
            },
            info: Some(Tier1Info {
                container: container.into(),
                duration_ms: Some(1),
                bitrate: Some(8_000_000),
                streams,
                tags: None,
            }),
            external: vec![],
            path: None,
            disc_parts: vec![],
            cue: None,
            wish: None,
        }
    }

    fn chrome() -> Capabilities {
        Capabilities {
            containers: vec!["mp4".into(), "webm".into(), "mkv".into()],
            video_codecs: vec!["h264".into(), "vp9".into(), "av1".into()],
            audio_codecs: vec!["aac".into(), "mp3".into(), "opus".into(), "flac".into()],
            subtitles: vec!["vtt".into()],
            ..Capabilities::default()
        }
    }

    fn firefox() -> Capabilities {
        Capabilities {
            containers: vec!["mp4".into(), "webm".into()],
            ..chrome()
        }
    }

    fn run(
        t: bool,
        caps: &Capabilities,
        src: &SourceView,
        audio: Option<u32>,
        sub: Option<u32>,
    ) -> Decision {
        run_with(t, true, caps, src, audio, sub)
    }

    fn run_with(
        t: bool,
        allowed: bool,
        caps: &Capabilities,
        src: &SourceView,
        audio: Option<u32>,
        sub: Option<u32>,
    ) -> Decision {
        LadderDecider { transcoder: t }.decide(&PlanInput {
            caps,
            source: src,
            audio_index: audio,
            subtitle_index: sub,
            burn_subtitle: false,
            video_transcode_allowed: allowed,
        })
    }

    #[test]
    fn a_dvd_folder_always_converts_even_for_a_client_that_takes_its_codecs() {
        use PlayMethod::*;
        let mut disc = source("mpeg", "h264", "aac", vec![]);
        disc.disc_parts = vec![
            "/m/D/VIDEO_TS/VTS_01_1.VOB".into(),
            "/m/D/VIDEO_TS/VTS_01_2.VOB".into(),
        ];
        let mut caps = chrome();
        caps.containers.push("mpeg".into());
        assert_eq!(
            run_with(true, true, &caps, &disc, None, None).method,
            Transcode
        );
        let off = run_with(true, false, &caps, &disc, None, None);
        assert_eq!(off.method, NeedsPlayer);
        assert!(off.reasons.contains(&Reason::TranscodingOff));
        // Without ffmpeg at all the plain decider also refuses to play one VOB as the movie.
        let none = run_with(false, true, &caps, &disc, None, None);
        assert_eq!(none.method, NeedsPlayer);
        assert!(none.reasons.contains(&Reason::NoTranscoder));
    }

    #[test]
    fn a_slow_line_with_converting_off_plays_the_file_as_it_is() {
        use PlayMethod::*;
        let mut slow = chrome();
        slow.max_bitrate = Some(2_000_000);
        let mp4 = source("mov,mp4,m4a,3gp,3g2,mj2", "h264", "aac", vec![]);
        for t in [true, false] {
            let off = run_with(t, false, &slow, &mp4, None, None);
            assert_eq!(off.method, DirectPlay, "transcoder {t}");
            assert!(off.reasons.contains(&Reason::BitrateTooHigh));
        }
        // Converting on: the slow line still gets a smaller stream.
        assert_eq!(
            run_with(true, true, &slow, &mp4, None, None).method,
            Transcode
        );
        // Audio the browser can not decode on top: only the audio is converted.
        let dts = source("mov,mp4,m4a,3gp,3g2,mj2", "h264", "dts", vec![]);
        assert_eq!(
            run_with(true, false, &slow, &dts, None, None).method,
            RemuxAudio
        );
    }

    #[test]
    fn switch_off_never_picks_a_video_transcode() {
        use PlayMethod::*;
        let mkv = "matroska,webm";
        // HEVC + DTS in a browser: on = transcode, off = needs a player with the reason.
        let src = source(mkv, "hevc", "dts", vec![]);
        let on = run_with(true, true, &chrome(), &src, None, None);
        assert_eq!(on.method, Transcode);
        let off = run_with(true, false, &chrome(), &src, None, None);
        assert_eq!(off.method, NeedsPlayer);
        assert!(off.reasons.contains(&Reason::TranscodingOff));
        assert!(off.reasons.contains(&Reason::VideoCodecUnsupported));
        // No re-encode needed: remux and audio-only conversion stay as they were.
        let audio_only = source(mkv, "h264", "dts", vec![]);
        assert_eq!(
            run_with(true, false, &chrome(), &audio_only, None, None).method,
            RemuxAudio
        );
        let remux = source(mkv, "h264", "aac", vec![]);
        assert_eq!(
            run_with(true, false, &firefox(), &remux, None, None).method,
            DirectStream
        );
        // Burn-in of an image subtitle would need an encode: the file plays as it is instead.
        let pgs = source(
            mkv,
            "h264",
            "aac",
            vec![stream(2, StreamKind::Subtitle, "hdmv_pgs_subtitle")],
        );
        let burn = run_with(true, false, &chrome(), &pgs, None, Some(2));
        assert_eq!(
            burn.method,
            if on_direct(&chrome(), &pgs) {
                DirectPlay
            } else {
                burn.method
            }
        );
        assert_ne!(burn.method, Transcode);
        assert!(burn.reasons.contains(&Reason::TranscodingOff));
    }

    fn on_direct(caps: &Capabilities, src: &SourceView) -> bool {
        DirectPlayDecider
            .decide(&PlanInput {
                caps,
                source: src,
                audio_index: None,
                subtitle_index: None,
                burn_subtitle: false,
                video_transcode_allowed: true,
            })
            .method
            == PlayMethod::DirectPlay
    }

    #[test]
    fn matrix_browser_profile_by_fixture_gives_the_stage() {
        use PlayMethod::*;
        let mkv = "matroska,webm";
        let mp4 = "mov,mp4,m4a,3gp,3g2,mj2";
        // (name, caps, container, video, audio, expected)
        let table: Vec<(&str, Capabilities, &str, &str, &str, PlayMethod)> = vec![
            (
                "mp4 h264/aac on chrome",
                chrome(),
                mp4,
                "h264",
                "aac",
                DirectPlay,
            ),
            (
                "mkv h264/aac on chrome",
                chrome(),
                mkv,
                "h264",
                "aac",
                DirectPlay,
            ),
            (
                "mkv h264/ac3 on chrome",
                chrome(),
                mkv,
                "h264",
                "ac3",
                RemuxAudio,
            ),
            (
                "mkv h264/dts on chrome",
                chrome(),
                mkv,
                "h264",
                "dts",
                RemuxAudio,
            ),
            (
                "mkv h264/truehd on firefox",
                firefox(),
                mkv,
                "h264",
                "truehd",
                RemuxAudio,
            ),
            (
                "mkv h264/aac on firefox",
                firefox(),
                mkv,
                "h264",
                "aac",
                DirectStream,
            ),
            (
                "mp4 h264/aac on firefox",
                firefox(),
                mp4,
                "h264",
                "aac",
                DirectPlay,
            ),
            (
                "mkv hevc/aac on firefox",
                firefox(),
                mkv,
                "hevc",
                "aac",
                Transcode,
            ),
            (
                "mkv hevc/dts on firefox",
                firefox(),
                mkv,
                "hevc",
                "dts",
                Transcode,
            ),
            (
                "mp4 vc1/aac on chrome",
                chrome(),
                mp4,
                "vc1",
                "aac",
                Transcode,
            ),
        ];
        for (name, caps, container, v, a, want) in table {
            let src = source(container, v, a, vec![]);
            let d = run(true, &caps, &src, None, None);
            assert_eq!(d.method, want, "{name}: {:?}", d.reasons);
            assert!(
                !d.reasons.contains(&Reason::NoTranscoder) || want == DirectPlay,
                "{name}"
            );
        }
    }

    #[test]
    fn without_ffmpeg_the_ladder_stops_at_direct_play() {
        let src = source("matroska,webm", "h264", "ac3", vec![]);
        let d = run(false, &chrome(), &src, None, None);
        assert_eq!(d.method, PlayMethod::NeedsPlayer);
        assert!(d.reasons.contains(&Reason::NoTranscoder));
    }

    #[test]
    fn audio_and_subtitle_choices_move_the_stage() {
        let subs = vec![
            stream(2, StreamKind::Audio, "aac"),
            stream(3, StreamKind::Subtitle, "subrip"),
            stream(4, StreamKind::Subtitle, "hdmv_pgs_subtitle"),
        ];
        let src = source("mov,mp4", "h264", "aac", subs);
        let c = chrome();
        assert_eq!(
            run(true, &c, &src, None, None).method,
            PlayMethod::DirectPlay
        );
        // The first audio track chosen explicitly changes nothing; another one needs a remux.
        assert_eq!(
            run(true, &c, &src, Some(1), None).method,
            PlayMethod::DirectPlay
        );
        let d = run(true, &c, &src, Some(2), None);
        assert_eq!(
            (d.method, d.reasons.last()),
            (PlayMethod::DirectStream, Some(&Reason::AudioTrackSelected))
        );
        // Text subtitle the browser renders as VTT: extraction = remux stage (plan 2.6).
        let d = run(true, &c, &src, None, Some(3));
        assert_eq!(
            (d.method, d.reasons.last()),
            (PlayMethod::DirectStream, Some(&Reason::SubtitleExtraction))
        );
        // Image subtitle without a renderer: burn-in = transcode; with `pgs` it stays direct.
        let d = run(true, &c, &src, None, Some(4));
        assert_eq!(
            (d.method, d.reasons.last()),
            (PlayMethod::Transcode, Some(&Reason::SubtitleBurnIn))
        );
        let mut pgs = chrome();
        pgs.subtitles.push("pgs".into());
        assert_eq!(
            run(true, &pgs, &src, None, Some(4)).method,
            PlayMethod::DirectPlay
        );
    }

    /// Decision and subtitle outcome like `Core::decide_plan_sub`, without a database.
    fn sub_plan(
        t: bool,
        allowed: bool,
        burn: bool,
        caps: &Capabilities,
        src: &SourceView,
        sub: u32,
    ) -> Decision {
        let input = PlanInput {
            caps,
            source: src,
            audio_index: None,
            subtitle_index: Some(sub),
            burn_subtitle: burn,
            video_transcode_allowed: allowed,
        };
        let mut d = LadderDecider { transcoder: t }.decide(&input);
        d.subtitle = subtitle_outcome(&input, &d);
        d
    }

    fn with_subs() -> SourceView {
        source(
            "matroska,webm",
            "h264",
            "aac",
            vec![
                stream(2, StreamKind::Subtitle, "subrip"),
                stream(3, StreamKind::Subtitle, "hdmv_pgs_subtitle"),
                stream(4, StreamKind::Subtitle, "dvd_subtitle"),
                stream(5, StreamKind::Subtitle, "dvb_subtitle"),
                stream(6, StreamKind::Subtitle, "mystery"),
            ],
        )
    }

    fn delivery(d: &Decision) -> SubtitleDelivery {
        d.subtitle.as_ref().expect("subtitle outcome").delivery
    }

    #[test]
    fn bitmap_tracks_burn_in_for_a_client_without_the_renderer() {
        let src = with_subs();
        let mut caps = chrome();
        caps.containers.push("matroska".into());
        for idx in [3, 4, 5] {
            let d = sub_plan(true, true, false, &caps, &src, idx);
            assert_eq!(d.method, PlayMethod::Transcode, "{idx}");
            assert_eq!(delivery(&d), SubtitleDelivery::BurnedIn, "{idx}");
            assert!(d.subtitle.as_ref().unwrap().bitmap);
        }
        // Each bitmap track has its own word: `pgs` does not cover VobSub or DVB.
        caps.subtitles.push("pgs".into());
        assert_eq!(
            delivery(&sub_plan(true, true, false, &caps, &src, 3)),
            SubtitleDelivery::Bitmap
        );
        assert_eq!(
            delivery(&sub_plan(true, true, false, &caps, &src, 4)),
            SubtitleDelivery::BurnedIn
        );
        assert_eq!(
            delivery(&sub_plan(true, true, false, &caps, &src, 5)),
            SubtitleDelivery::BurnedIn
        );
        caps.subtitles.extend(["vobsub".into(), "dvb".into()]);
        for idx in [3, 4, 5] {
            let d = sub_plan(true, true, false, &caps, &src, idx);
            assert_eq!(d.method, PlayMethod::DirectPlay, "{idx}");
            assert_eq!(delivery(&d), SubtitleDelivery::Bitmap, "{idx}");
        }
    }

    #[test]
    fn who_may_not_convert_gets_the_reason_and_never_a_converted_stream() {
        let ask = |src: &SourceView, sub: Option<u32>| {
            let caps = chrome();
            let input = PlanInput {
                caps: &caps,
                source: src,
                audio_index: None,
                subtitle_index: sub,
                burn_subtitle: false,
                video_transcode_allowed: true,
            };
            let mut d = decide_without_right(&input);
            d.subtitle = subtitle_outcome(&input, &d);
            d
        };
        // Picture, sound and container each: with the right all three get a stream.
        for src in [
            source("mp4", "mpeg2video", "aac", vec![]),
            source("mp4", "h264", "dts", vec![]),
            source("avi", "h264", "aac", vec![]),
        ] {
            assert_ne!(
                run(true, &chrome(), &src, None, None).method,
                PlayMethod::NeedsPlayer
            );
            let d = ask(&src, None);
            assert_eq!(d.method, PlayMethod::NeedsPlayer, "{d:?}");
            assert!(d.reasons.contains(&Reason::TranscodingNotAllowed), "{d:?}");
            assert!(!d.reasons.contains(&Reason::NoTranscoder), "{d:?}");
        }
        // What the client plays as it is stays untouched; a subtitle that needs the encoder is named.
        let good = source("mp4", "h264", "aac", vec![]);
        assert_eq!(ask(&good, None).method, PlayMethod::DirectPlay);
        assert!(ask(&good, None).reasons.is_empty());
        assert_eq!(
            delivery(&ask(&with_subs(), Some(3))),
            SubtitleDelivery::NeedsTranscode
        );
    }

    #[test]
    fn a_bitmap_track_is_never_text_and_never_silent_when_conversion_is_off() {
        let src = with_subs();
        let caps = chrome();
        for (t, allowed) in [(true, false), (false, true)] {
            let d = sub_plan(t, allowed, false, &caps, &src, 3);
            assert_eq!(
                delivery(&d),
                SubtitleDelivery::NeedsTranscode,
                "{t} {allowed}"
            );
            assert_ne!(d.method, PlayMethod::Transcode);
        }
        let off = sub_plan(true, false, false, &caps, &src, 3);
        assert!(off.reasons.contains(&Reason::TranscodingOff));
        // An unknown format cannot be shown at all.
        assert_eq!(
            delivery(&sub_plan(true, true, false, &caps, &src, 6)),
            SubtitleDelivery::Unsupported
        );
    }

    #[test]
    fn the_client_can_ask_for_a_text_track_to_be_burned_in() {
        let src = with_subs();
        let caps = chrome();
        let plain = sub_plan(true, true, false, &caps, &src, 2);
        assert_eq!(delivery(&plain), SubtitleDelivery::Text);
        assert_ne!(plain.method, PlayMethod::Transcode);
        let burn = sub_plan(true, true, true, &caps, &src, 2);
        assert_eq!(burn.method, PlayMethod::Transcode);
        assert_eq!(burn.reasons.last(), Some(&Reason::SubtitleBurnIn));
        assert_eq!(delivery(&burn), SubtitleDelivery::BurnedIn);
        // Conversion off: the answer says what is missing instead of dropping the request.
        let off = sub_plan(true, false, true, &caps, &src, 2);
        assert_eq!(delivery(&off), SubtitleDelivery::NeedsTranscode);
        assert!(off.reasons.contains(&Reason::TranscodingOff));
    }

    #[test]
    fn a_client_whose_list_has_no_text_format_gets_the_track_burned_in() {
        let src = with_subs();
        let mut caps = chrome();
        caps.subtitles = vec!["pgs".into()];
        let d = sub_plan(true, true, false, &caps, &src, 2);
        assert_eq!(delivery(&d), SubtitleDelivery::BurnedIn);
        // The track's own format or WebVTT is enough.
        caps.subtitles = vec!["srt".into()];
        assert_eq!(
            delivery(&sub_plan(true, true, false, &caps, &src, 2)),
            SubtitleDelivery::Text
        );
        // A client that lists nothing is not judged: it gets text from the subtitle route.
        caps.subtitles.clear();
        let d = sub_plan(true, true, false, &caps, &src, 2);
        assert_eq!(delivery(&d), SubtitleDelivery::Text);
        assert_ne!(d.method, PlayMethod::Transcode);
    }

    #[test]
    fn a_sidecar_text_track_cannot_be_burned_in() {
        let mut src = with_subs();
        let mut ext = stream(7, StreamKind::Subtitle, "subrip");
        ext.is_external = true;
        src.info.as_mut().unwrap().streams.push(ext);
        let d = sub_plan(true, true, true, &chrome(), &src, 7);
        assert_eq!(delivery(&d), SubtitleDelivery::Text);
        assert_ne!(d.method, PlayMethod::Transcode);
    }

    fn audio_track(idx: u32, codec: &str, lang: &str, default: bool) -> StreamRow {
        StreamRow {
            language: Some(lang.into()),
            is_default: default,
            ..stream(idx, StreamKind::Audio, codec)
        }
    }

    fn two_audio(first: StreamRow, second: StreamRow) -> SourceView {
        let mut src = source("matroska,webm", "h264", "aac", vec![]);
        let info = src.info.as_mut().unwrap();
        info.streams.retain(|s| s.kind != Some(StreamKind::Audio));
        info.streams.extend([first, second]);
        src
    }

    #[test]
    fn the_decision_names_the_audio_track_that_plays() {
        let c = chrome();
        // Default TrueHD, EAC3 in the same language: the browser gets EAC3 (needs `eac3` in caps).
        let mut caps = c.clone();
        caps.audio_codecs.push("eac3".into());
        let src = two_audio(
            audio_track(1, "truehd", "eng", true),
            audio_track(2, "eac3", "eng", false),
        );
        let d = run(true, &caps, &src, None, None);
        assert_eq!(d.audio_index, Some(2));
        assert_eq!(
            (d.method, d.reasons.last()),
            (PlayMethod::DirectStream, Some(&Reason::AudioTrackSelected))
        );
        // Only unplayable tracks: the default is converted.
        let src = two_audio(
            audio_track(1, "truehd", "eng", true),
            audio_track(2, "dts", "eng", false),
        );
        let d = run(true, &c, &src, None, None);
        assert_eq!((d.method, d.audio_index), (PlayMethod::RemuxAudio, Some(1)));
        // The user picks DTS although a playable track exists: that track is converted.
        let src = two_audio(
            audio_track(1, "aac", "eng", true),
            audio_track(2, "dts", "eng", false),
        );
        let d = run(true, &c, &src, Some(2), None);
        assert_eq!((d.method, d.audio_index), (PlayMethod::RemuxAudio, Some(2)));
        assert!(d.reasons.contains(&Reason::AudioCodecUnsupported));
        // Playable default: unchanged Direct Play.
        let d = run(true, &c, &src, None, None);
        assert_eq!((d.method, d.audio_index), (PlayMethod::DirectPlay, Some(1)));
        // The default's language wins over an earlier playable track in another one.
        let mut src = two_audio(
            audio_track(1, "truehd", "deu", true),
            audio_track(2, "aac", "eng", false),
        );
        src.info
            .as_mut()
            .unwrap()
            .streams
            .push(audio_track(3, "mp3", "deu", false));
        assert_eq!(run(true, &c, &src, None, None).audio_index, Some(3));
        // Without ffmpeg a track the plain file would not play is not Direct Play.
        let d = run(false, &c, &src, None, None);
        assert_eq!(d.method, PlayMethod::NeedsPlayer);
    }

    /// A source as a person with this sound language gets it.
    fn heard_in(language: &str, mut src: SourceView) -> SourceView {
        src.wish = Some(Arc::new(crate::TrackWish::for_sound(language)));
        src
    }

    #[test]
    fn the_language_of_the_person_plays_when_the_client_can_have_it() {
        let c = chrome();
        let src = heard_in(
            "de",
            two_audio(
                audio_track(1, "aac", "eng", true),
                audio_track(2, "aac", "deu", false),
            ),
        );
        // Not the first track of the file: it comes as a stream that maps it.
        let d = run(true, &c, &src, None, None);
        assert_eq!(
            (d.method, d.audio_index),
            (PlayMethod::DirectStream, Some(2))
        );
        // The choice of the client stays the choice.
        let d = run(true, &c, &src, Some(1), None);
        assert_eq!((d.method, d.audio_index), (PlayMethod::DirectPlay, Some(1)));
        // A sound the client cannot decode is converted, not swapped for another language.
        let mut src = heard_in(
            "de",
            two_audio(
                audio_track(1, "aac", "eng", true),
                audio_track(2, "truehd", "deu", false),
            ),
        );
        let d = run(true, &c, &src, None, None);
        assert_eq!((d.method, d.audio_index), (PlayMethod::RemuxAudio, Some(2)));
        // Without a converter the film plays in the file's own language instead of not at all.
        let d = DirectPlayDecider.decide(&PlanInput {
            caps: &c,
            source: &src,
            audio_index: None,
            subtitle_index: None,
            burn_subtitle: false,
            video_transcode_allowed: true,
        });
        assert_eq!((d.method, d.audio_index), (PlayMethod::DirectPlay, Some(1)));
        // A second German track the client decodes comes before a conversion.
        let info = src.info.as_mut().unwrap();
        info.streams.push(audio_track(3, "aac", "ger", false));
        let d = run(true, &c, &src, None, None);
        assert_eq!(
            (d.method, d.audio_index),
            (PlayMethod::DirectStream, Some(3))
        );
    }
}
