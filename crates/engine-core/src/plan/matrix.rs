//! Every play decision of both APIs over the whole field of circumstances. The rules are checked as
//! invariants in every cell; a chosen quality that is not kept must always say why.

use std::sync::LazyLock;

use engine_domain::{FileKind, FileRow};
use serde_json::{Value, json};

use super::*;
use crate::conditions::{Rate, rate_of};
use crate::transcode::{Aud, ClientProfile, PlayMethod as Jf, Rules, Verdict, Vid, judge};

const MBIT: u64 = 1_000_000;
/// 100 minutes.
const RUNTIME_MS: i64 = 6_000_000;
const SOUND: i64 = 640_000;

fn size_for(bps: u64) -> u64 {
    bps * (RUNTIME_MS as u64 / 1000) / 8
}

fn film(codec: &str, range: &str, stored: Option<i64>, size: u64, ms: Option<i64>) -> SourceView {
    let (video_range, dv_profile, dv_bl_compat_id) = match range {
        "dv5" => ("DolbyVision", Some(5), Some(0)),
        "dv7" => ("DolbyVision", Some(7), Some(6)),
        "dv8" => ("DolbyVision", Some(8), Some(1)),
        "hdr10" => ("HDR10", None, None),
        "hlg" => ("HLG", None, None),
        _ => ("SDR", None, None),
    };
    let video = StreamRow {
        idx: 0,
        kind: Some(StreamKind::Video),
        codec: Some(codec.into()),
        width: Some(3840),
        height: Some(2160),
        video_range: Some(video_range.into()),
        dv_profile,
        dv_bl_compat_id,
        dv_el_present: Some(range == "dv7"),
        ..StreamRow::default()
    };
    let sound = StreamRow {
        idx: 1,
        kind: Some(StreamKind::Audio),
        codec: Some("aac".into()),
        channels: Some(6),
        bit_rate: Some(SOUND),
        is_default: true,
        ..StreamRow::default()
    };
    SourceView {
        file: FileRow {
            id: Id::from_bytes([0u8; 16]),
            dir_id: Id::from_bytes([0u8; 16]),
            name: "film.mkv".into(),
            size,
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
            container: "mkv".into(),
            duration_ms: ms,
            bitrate: stored,
            streams: vec![video, sound],
            tags: None,
        }),
        external: vec![],
        path: None,
        disc_parts: vec![],
        cue: None,
        wish: None,
    }
}

/// One player, as it describes itself to each API.
struct Client {
    name: &'static str,
    caps: Capabilities,
    profile: Value,
    /// Plays the film in every codec and range as it is.
    plays_all: bool,
}

fn words(list: &str) -> Vec<String> {
    list.split(',').map(str::to_owned).collect()
}

/// A Jellyfin app that lists what it takes; `sdr` adds the range condition of a browser.
fn listing(container: &str, video: &str, audio: &str, sdr: bool) -> Value {
    json!({
        "DirectPlayProfiles": [{"Container": container, "Type": "Video", "VideoCodec": video, "AudioCodec": audio}],
        "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                                 "VideoCodec": "h264", "AudioCodec": "aac"}],
        "CodecProfiles": if sdr {
            json!([{"Type": "Video", "Conditions": [{"Condition": "EqualsAny",
                "Property": "VideoRangeType", "Value": "SDR", "IsRequired": false}]}])
        } else {
            json!([])
        }
    })
}

/// Built once: every cell asks for them.
static CLIENTS: LazyLock<Vec<Client>> = LazyLock::new(|| {
    let caps = |containers: &str, video: &str, all: bool| {
        Capabilities {
            containers: words(containers),
            video_codecs: words(video),
            audio_codecs: words("aac,mp3"),
            hdr: all,
            dv: all,
            ..Capabilities::default()
        }
        .normalised()
    };
    // `DeviceProfile::vlc` of the Swiftly Player: one entry per container without a codec list.
    let swiftly_containers = "mkv,mp4,mov,m4v,avi,flv,webm,asf,wmv,ts,m2ts,mts,mpegts,mpg,mpeg,vob,3gp,3g2,ogg,ogv,ogm,rm,rmvb,divx,f4v,mk3d,nsv,dav,wtv";
    let swiftly_direct: Vec<Value> = words(swiftly_containers)
        .iter()
        .map(|c| json!({"Container": c, "Type": "Video"}))
        .collect();
    vec![
        Client {
            name: "Swiftly Player",
            caps: caps(swiftly_containers, "h264,hevc,av1,vp9", true),
            profile: json!({
                "Name": "Swiftly (VLC)",
                "DirectPlayProfiles": swiftly_direct,
                "TranscodingProfiles": [{"Container": "ts", "Type": "Video", "VideoCodec": "h264",
                    "AudioCodec": "aac", "Context": "Streaming", "Protocol": "hls"}],
                "CodecProfiles": []
            }),
            plays_all: true,
        },
        Client {
            name: "web client",
            caps: caps("mp4,m4v,webm,mkv,matroska", "h264,vp9,av1", false),
            profile: listing("mp4,m4v,webm,mkv", "h264,vp9,av1", "aac,mp3", true),
            plays_all: false,
        },
        Client {
            name: "app with every codec",
            caps: caps("mkv,mp4,mov,m4v,ts,avi", "h264,hevc,av1,vp9", true),
            profile: listing(
                "mkv,mp4,mov,m4v,ts,avi",
                "h264,hevc,av1,vp9",
                "aac,mp3",
                false,
            ),
            plays_all: true,
        },
        Client {
            name: "app like a browser",
            caps: caps("mp4,m4v", "h264", false),
            profile: listing("mp4,m4v", "h264", "aac,mp3", true),
            plays_all: false,
        },
    ]
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Weighs {
    KnownBelow,
    KnownAbove,
    /// No number, but size and duration: 12 Mbit/s.
    Estimated,
    /// A number far below size over duration (12 Mbit/s): it cannot be true.
    Nonsense,
    /// Neither number nor duration.
    Unknown,
}

struct Cell<'a> {
    ffmpeg: bool,
    switch: bool,
    right: bool,
    limit: Option<u64>,
    range: &'static str,
    weighs: Weighs,
    codec: &'static str,
    client: &'a Client,
}

impl Cell<'_> {
    fn label(&self) -> String {
        format!(
            "{} | {} {} {:?} | limit {:?} | ffmpeg {} switch {} right {}",
            self.client.name,
            self.codec,
            self.range,
            self.weighs,
            self.limit,
            self.ffmpeg,
            self.switch,
            self.right
        )
    }

    fn source(&self) -> SourceView {
        let max = self.limit.unwrap_or(10 * MBIT);
        let known = |bps: u64| {
            film(
                self.codec,
                self.range,
                Some(bps as i64),
                size_for(bps),
                Some(RUNTIME_MS),
            )
        };
        let sized = |stored| {
            film(
                self.codec,
                self.range,
                stored,
                size_for(12 * MBIT),
                Some(RUNTIME_MS),
            )
        };
        match self.weighs {
            Weighs::KnownBelow => known(max / 2),
            Weighs::KnownAbove => known(max * 2),
            Weighs::Estimated => sized(None),
            Weighs::Nonsense => sized(Some(1000)),
            Weighs::Unknown => film(self.codec, self.range, None, size_for(12 * MBIT), None),
        }
    }

    /// Counts the film as too heavy? Worked out here, not asked of the code.
    fn over(&self) -> bool {
        self.limit.is_some_and(|max| match self.weighs {
            Weighs::KnownBelow => false,
            Weighs::KnownAbove => true,
            Weighs::Estimated | Weighs::Nonsense => 12 * MBIT > max,
            // 2160p of unknown weight: 60 Mbit/s.
            Weighs::Unknown => 60 * MBIT > max,
        })
    }

    fn may_convert(&self) -> bool {
        self.ffmpeg && self.switch && self.right && self.range != "dv5"
    }

    /// What a reason for "not converted" claims about the world has to be so.
    fn is_true(&self, word: &str) -> bool {
        match word {
            "no_transcoder" => !self.ffmpeg,
            "transcoding_off" => !self.switch,
            "transcoding_not_allowed" => !self.right,
            "dolby_vision_unconvertible" => self.range == "dv5",
            _ => false,
        }
    }

    /// As `Core::decide_plan_sub` asks.
    fn swiftly(&self) -> (PlayMethod, Vec<String>) {
        let caps = Capabilities {
            max_bitrate: self.limit,
            ..self.client.caps.clone()
        };
        let source = self.source();
        let input = PlanInput {
            caps: &caps,
            source: &source,
            audio_index: None,
            subtitle_index: None,
            burn_subtitle: false,
            video_transcode_allowed: self.switch,
            dv5_convertible: false,
            failed: &[],
        };
        let d = if !self.ffmpeg {
            DirectPlayDecider.decide(&input)
        } else if !self.right {
            decide_without_right(&input)
        } else {
            LadderDecider { transcoder: true }.decide(&input)
        };
        (d.method, d.reasons.iter().map(wire).collect())
    }

    /// As `Core::decide_play` asks.
    fn jellyfin(&self) -> Verdict {
        let mut p = ClientProfile::new(&self.client.profile);
        p.max_bitrate = self.limit.map(|l| l as i64);
        judge(
            &self.source(),
            Some(&p),
            p.max_bitrate,
            Rules {
                transcoder: self.ffmpeg,
                switch: self.switch,
                right: self.right,
                dv5: false,
            },
        )
    }
}

fn wire(r: &Reason) -> String {
    serde_json::to_value(r)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

const BLOCKERS: [&str; 4] = [
    "no_transcoder",
    "transcoding_off",
    "transcoding_not_allowed",
    "dolby_vision_unconvertible",
];

fn has<S: AsRef<str>>(list: &[S], word: &str) -> bool {
    list.iter().any(|w| w.as_ref() == word)
}

fn blockers<S: AsRef<str>>(list: &[S]) -> Vec<&str> {
    list.iter()
        .map(AsRef::as_ref)
        .filter(|w| BLOCKERS.contains(w))
        .collect()
}

/// Runs `check` on every cell and reports all that fail (the first ten in words).
fn every_cell(check: impl Fn(&Cell<'_>) -> std::result::Result<(), String>) {
    let (mut cells, mut bad) = (0, Vec::new());
    let yes_no = [true, false];
    for client in CLIENTS.iter() {
        for (ffmpeg, switch, right) in yes_no
            .iter()
            .flat_map(|f| yes_no.iter().map(move |s| (*f, *s)))
            .flat_map(|(f, s)| yes_no.iter().map(move |r| (f, s, *r)))
        {
            for limit in [None, Some(40), Some(20), Some(8), Some(4)] {
                for range in ["sdr", "hdr10", "hlg", "dv5", "dv7", "dv8"] {
                    for weighs in [
                        Weighs::KnownBelow,
                        Weighs::KnownAbove,
                        Weighs::Estimated,
                        Weighs::Nonsense,
                        Weighs::Unknown,
                    ] {
                        for codec in ["h264", "hevc", "av1"] {
                            let cell = Cell {
                                ffmpeg,
                                switch,
                                right,
                                limit: limit.map(|l| l * MBIT),
                                range,
                                weighs,
                                codec,
                                client,
                            };
                            cells += 1;
                            if let Err(e) = check(&cell) {
                                bad.push(format!("{}: {e}", cell.label()));
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cells, 4 * 8 * 5 * 6 * 5 * 3);
    assert!(
        bad.is_empty(),
        "{} of {cells} cells:\n{}",
        bad.len(),
        bad.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
    );
}

fn ensure(ok: bool, what: &str, seen: &dyn std::fmt::Debug) -> std::result::Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(format!("{what}: {seen:?}"))
    }
}

/// The heavy word a cell has to carry.
fn heavy_word(c: &Cell<'_>) -> Option<&'static str> {
    c.over().then_some(if c.weighs == Weighs::Unknown {
        "bitrate_unknown"
    } else {
        "bitrate_too_high"
    })
}

fn names_the_weight<S: AsRef<str>>(c: &Cell<'_>, why: &[S]) -> bool {
    ["bitrate_too_high", "bitrate_unknown"]
        .iter()
        .all(|w| has(why, w) == (heavy_word(c) == Some(w)))
}

#[test]
fn the_swiftly_api_keeps_the_limit_or_says_why_not() {
    every_cell(|c| {
        let (method, why) = c.swiftly();
        let seen = (method, &why);
        let converts = method == PlayMethod::Transcode;
        ensure(
            !converts || c.may_convert(),
            "converts without leave",
            &seen,
        )?;
        ensure(
            method == PlayMethod::DirectPlay || !why.is_empty(),
            "no reason",
            &seen,
        )?;
        ensure(
            names_the_weight(c, &why),
            "wrong word for the weight",
            &seen,
        )?;
        ensure(
            blockers(&why).iter().all(|w| c.is_true(w)),
            "a reason that is not so",
            &seen,
        )?;
        if c.over() {
            ensure(converts == c.may_convert(), "the limit is not kept", &seen)?;
            ensure(
                converts || !blockers(&why).is_empty(),
                "the limit is ignored without a reason",
                &seen,
            )?;
        }
        if c.client.plays_all && !converts {
            ensure(
                method == PlayMethod::DirectPlay,
                "refuses what the client plays",
                &seen,
            )?;
            ensure(c.over() || why.is_empty(), "a reason for nothing", &seen)?;
        }
        Ok(())
    });
}

#[test]
fn the_jellyfin_api_keeps_the_limit_or_says_why_not() {
    every_cell(|c| {
        let v = c.jellyfin();
        let converts = v.decision.as_ref().is_some_and(|d| d.video != Vid::Copy);
        ensure(!converts || c.may_convert(), "converts without leave", &v)?;
        ensure(!v.why.is_empty(), "no reason", &v)?;
        ensure(names_the_weight(c, &v.why), "wrong word for the weight", &v)?;
        ensure(
            blockers(&v.why).iter().all(|w| c.is_true(w)),
            "a reason that is not so",
            &v,
        )?;
        if let Some(d) = &v.decision {
            ensure(
                d.method == Jf::DirectPlay || !d.reasons.is_empty(),
                "a stream without TranscodeReasons",
                &v,
            )?;
        }
        if let Some(limit) = c.limit.filter(|_| converts) {
            let d = v.decision.as_ref().unwrap();
            let sound = match d.audio {
                Aud::Copy => SOUND as u64,
                Aud::Aac => d.sound.map_or(0, |s| s.bitrate.into()),
            };
            ensure(
                u64::from(d.max_bitrate.unwrap_or(u32::MAX)) + sound <= limit,
                "converted above the limit",
                &v,
            )?;
        }
        if c.over() {
            ensure(converts == c.may_convert(), "the limit is not kept", &v)?;
            ensure(
                converts || !blockers(&v.why).is_empty(),
                "the limit is ignored without a reason",
                &v,
            )?;
            // The word the apps know, also for a file of unknown weight.
            ensure(
                !converts
                    || has(
                        &v.decision.as_ref().unwrap().reasons,
                        "ContainerBitrateExceedsLimit",
                    ),
                "TranscodeReasons lack the bitrate",
                &v,
            )?;
        }
        if c.client.plays_all && (!c.over() || c.weighs == Weighs::Unknown) && !converts {
            ensure(
                v.decision
                    .as_ref()
                    .is_some_and(|d| d.method == Jf::DirectPlay),
                "refuses what the client plays",
                &v,
            )?;
        }
        Ok(())
    });
}

/// The same player gets the same picture from both, for the same reason. One difference is meant: a
/// file known to be too heavy that cannot be converted plays as it is on the Swiftly API, with the
/// reason; Jellyfin apps get `NoCompatibleStream`, as they do from Jellyfin.
#[test]
fn both_apis_judge_alike() {
    every_cell(|c| {
        let (method, why) = c.swiftly();
        let v = c.jellyfin();
        let seen = (method, &why, &v);
        ensure(
            (method == PlayMethod::Transcode)
                == v.decision.as_ref().is_some_and(|d| d.video != Vid::Copy),
            "one converts the picture, the other does not",
            &seen,
        )?;
        for w in ["bitrate_too_high", "bitrate_unknown"] {
            ensure(has(&why, w) == has(&v.why, w), "weight", &seen)?;
        }
        ensure(
            blockers(&why).iter().all(|w| has(&v.why, w)),
            "another reason",
            &seen,
        )?;
        if c.ffmpeg && v.decision.is_none() && method != PlayMethod::NeedsPlayer {
            ensure(
                heavy_word(c) == Some("bitrate_too_high"),
                "only one refuses",
                &seen,
            )?;
        }
        Ok(())
    });
}

/// The cases people reported, spelled out.
#[test]
fn the_famous_cases() {
    let film = |weighs, range, client: usize, limit: u64, (ffmpeg, switch, right)| Cell {
        ffmpeg,
        switch,
        right,
        limit: Some(limit * MBIT),
        range,
        weighs,
        codec: "hevc",
        client: &CLIENTS[client],
    };
    let all = (true, true, true);
    let (direct, converted) = (PlayMethod::DirectPlay, PlayMethod::Transcode);
    use Weighs::*;
    let table = [
        // The film that stayed original without a hint: nobody knew its weight.
        (
            film(Unknown, "sdr", 0, 8, all),
            converted,
            "bitrate_unknown",
            Some(Jf::Transcode),
            "bitrate_unknown",
        ),
        (
            film(KnownAbove, "hdr10", 0, 8, all),
            converted,
            "bitrate_too_high",
            Some(Jf::Transcode),
            "bitrate_too_high",
        ),
        (
            film(KnownBelow, "hdr10", 0, 20, all),
            direct,
            "",
            Some(Jf::DirectPlay),
            "fits_limit",
        ),
        (
            film(KnownAbove, "sdr", 0, 8, (true, false, true)),
            direct,
            "bitrate_too_high transcoding_off",
            None,
            "bitrate_too_high transcoding_off",
        ),
        (
            film(Unknown, "sdr", 0, 8, (true, false, true)),
            direct,
            "bitrate_unknown transcoding_off",
            Some(Jf::DirectPlay),
            "bitrate_unknown transcoding_off",
        ),
        (
            film(KnownAbove, "sdr", 0, 8, (true, true, false)),
            direct,
            "bitrate_too_high transcoding_not_allowed",
            None,
            "bitrate_too_high transcoding_not_allowed",
        ),
        (
            film(KnownAbove, "sdr", 0, 8, (false, true, true)),
            direct,
            "bitrate_too_high no_transcoder",
            Some(Jf::DirectPlay),
            "bitrate_too_high no_transcoder",
        ),
        (
            film(KnownAbove, "dv5", 0, 8, all),
            direct,
            "bitrate_too_high dolby_vision_unconvertible",
            None,
            "bitrate_too_high dolby_vision_unconvertible",
        ),
    ];
    for (c, method, why, jf, jf_why) in table {
        let (m, w) = c.swiftly();
        assert_eq!((m, w.join(" ").as_str()), (method, why), "{}", c.label());
        let v = c.jellyfin();
        assert_eq!(
            (v.decision.map(|d| d.method), v.why.join(" ").as_str()),
            (jf, jf_why),
            "{}",
            c.label()
        );
    }
}

/// What an app can do to get round a decision still leaves a reason.
#[test]
fn an_app_that_wants_no_conversion_or_says_nothing_is_named() {
    let heavy = film(
        "h264",
        "sdr",
        Some(20_000_000),
        size_for(20 * MBIT),
        Some(RUNTIME_MS),
    );
    let rules = Rules {
        transcoder: true,
        switch: true,
        right: true,
        dv5: false,
    };
    let mut p = ClientProfile::new(&CLIENTS[2].profile);
    p.max_bitrate = Some(8_000_000);
    p.allow_transcoding = Some(false);
    let v = judge(&heavy, Some(&p), None, rules);
    assert_eq!(v.decision, None);
    assert_eq!(v.why, ["bitrate_too_high", "app_refuses_transcoding"]);

    let silent = judge(&heavy, None, Some(8_000_000), rules);
    assert_eq!(silent.decision.map(|d| d.method), Some(Jf::DirectPlay));
    assert_eq!(silent.why, ["bitrate_too_high", "no_device_profile"]);
    assert_eq!(judge(&heavy, None, None, rules).why, ["no_limit"]);
}

#[test]
fn the_rate_is_the_probes_then_size_over_duration_then_unknown() {
    let rate = |stored, size, ms| rate_of(&film("h264", "sdr", stored, size, ms)).unwrap();
    let size = size_for(12 * MBIT);
    let long = Some(RUNTIME_MS);
    assert_eq!(rate(Some(11_000_000), size, long), Rate::Known(11 * MBIT));
    for wrong in [None, Some(0), Some(-5), Some(200_000)] {
        assert_eq!(
            rate(wrong, size, long),
            Rate::Estimated(12 * MBIT),
            "{wrong:?}"
        );
    }
    // A number stands when nothing speaks against it.
    assert_eq!(rate(Some(200_000), size, None), Rate::Known(200_000));
    let unknown = Rate::Unknown { typical: 60 * MBIT };
    for (size, ms) in [(size, None), (size, Some(0)), (size, Some(-1)), (0, long)] {
        assert_eq!(rate(None, size, ms), unknown, "{size} {ms:?}");
    }
    assert!(!unknown.over(60 * MBIT) && unknown.over(40 * MBIT));
    assert!(!unknown.over(0), "a limit of 0 is none");

    // By size of the picture; a wide film counts by its width.
    for (w, h, mbit) in [
        (Some(3840), Some(1600), 60),
        (Some(1920), Some(1088), 20),
        (Some(1920), Some(800), 20),
        (Some(1280), Some(534), 8),
        (Some(720), Some(576), 4),
        (None, Some(720), 8),
        (None, None, 60),
    ] {
        let mut src = film("h264", "sdr", None, 0, None);
        let v = &mut src.info.as_mut().unwrap().streams[0];
        (v.width, v.height) = (w, h);
        let typical = mbit * MBIT;
        assert_eq!(
            rate_of(&src),
            Some(Rate::Unknown { typical }),
            "{w:?} {h:?}"
        );
    }

    let mut unread = film("h264", "sdr", None, size, None);
    unread.info = None;
    assert_eq!(rate_of(&unread), Some(unknown));
    let mut book = unread.clone();
    book.file.kind = FileKind::Book;
    assert_eq!(rate_of(&book), None);
}

/// A file the server has not read yet, with a limit: converted, or played with the reason.
#[test]
fn a_file_not_read_yet_does_not_slip_past_the_limit() {
    let mut src = film("h264", "sdr", None, 1, None);
    src.info = None;
    let ask = |limit: Option<u64>, ffmpeg: bool, switch: bool| {
        let caps = Capabilities {
            max_bitrate: limit,
            ..CLIENTS[0].caps.clone()
        };
        let input = PlanInput {
            caps: &caps,
            source: &src,
            audio_index: None,
            subtitle_index: None,
            burn_subtitle: false,
            video_transcode_allowed: switch,
            dv5_convertible: false,
            failed: &[],
        };
        let d = if ffmpeg {
            LadderDecider { transcoder: true }.decide(&input)
        } else {
            DirectPlayDecider.decide(&input)
        };
        (d.method, d.reasons)
    };
    use PlayMethod::{DirectPlay, Transcode};
    use Reason::*;
    let low = Some(8 * MBIT);
    assert_eq!(ask(None, true, true), (DirectPlay, vec![NotProbed]));
    assert_eq!(
        ask(low, true, true),
        (Transcode, vec![NotProbed, BitrateUnknown])
    );
    assert_eq!(
        ask(low, true, false),
        (DirectPlay, vec![NotProbed, BitrateUnknown, TranscodingOff])
    );
    assert_eq!(
        ask(low, false, true),
        (DirectPlay, vec![NotProbed, BitrateUnknown, NoTranscoder])
    );
}

/// Real files, as the prober reads them. `Ohnekopf` has no length in its head (only in its tracks)
/// and so no rate, `Live` has neither: they stayed original at every limit.
#[test]
fn real_files_without_a_rate_keep_the_limit() {
    let table = [
        (
            "Normal",
            Some(9_627_622),
            Some(90_023),
            108_338_433,
            "h264",
            "sdr",
            1080,
            [false, true, true],
        ),
        (
            "Klein",
            Some(2_230_093),
            Some(90_023),
            25_094_967,
            "h264",
            "sdr",
            1080,
            [false, false, false],
        ),
        (
            "Ohnekopf",
            None,
            Some(90_023),
            108_338_433,
            "h264",
            "sdr",
            1080,
            [false, true, true],
        ),
        (
            "Live",
            None,
            None,
            108_367_391,
            "h264",
            "sdr",
            1080,
            [false, true, true],
        ),
        (
            "Hdr",
            Some(25_365_382),
            Some(40_023),
            126_899_840,
            "hevc",
            "hdr10",
            2160,
            [true, true, true],
        ),
    ];
    let client = &CLIENTS[0];
    for (name, stored, ms, size, codec, range, height, want) in table {
        let mut src = film(codec, range, stored, size, ms);
        let v = &mut src.info.as_mut().unwrap().streams[0];
        (v.width, v.height) = (Some(height / 9 * 16), Some(height));
        for (limit, converts) in [20, 8, 4].into_iter().zip(want) {
            let caps = Capabilities {
                max_bitrate: Some(limit * MBIT),
                ..client.caps.clone()
            };
            let d = LadderDecider { transcoder: true }.decide(&PlanInput {
                caps: &caps,
                source: &src,
                audio_index: None,
                subtitle_index: None,
                burn_subtitle: false,
                video_transcode_allowed: true,
                dv5_convertible: false,
                failed: &[],
            });
            let swiftly = d.method == PlayMethod::Transcode;
            assert_eq!(swiftly, converts, "Swiftly API: {name} at {limit}: {d:?}");
            let mut p = ClientProfile::new(&client.profile);
            p.max_bitrate = Some((limit * MBIT) as i64);
            let rules = Rules {
                transcoder: true,
                switch: true,
                right: true,
                dv5: false,
            };
            let v = judge(&src, Some(&p), None, rules);
            let jellyfin = v.decision.as_ref().is_some_and(|d| d.video == Vid::H264);
            assert_eq!(jellyfin, converts, "Jellyfin API: {name} at {limit}: {v:?}");
        }
    }
}

#[test]
fn the_words_of_the_list_are_the_words_of_the_wire() {
    for r in [
        Reason::ContainerUnsupported,
        Reason::VideoCodecUnsupported,
        Reason::AudioCodecUnsupported,
        Reason::ResolutionTooHigh,
        Reason::BitrateTooHigh,
        Reason::HdrUnsupported,
        Reason::NoTranscoder,
        Reason::TranscodingOff,
        Reason::TranscodingNotAllowed,
        Reason::AudioTrackSelected,
        Reason::SubtitleExtraction,
        Reason::SubtitleBurnIn,
        Reason::NotProbed,
        Reason::BitrateUnknown,
        Reason::DolbyVisionUnconvertible,
        Reason::Unknown,
    ] {
        assert_eq!(wire(&r), reason_word(r));
    }
}
