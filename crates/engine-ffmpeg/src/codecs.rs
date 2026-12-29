//! The `CODECS`, `RESOLUTION`, `VIDEO-RANGE` and `FRAME-RATE` attributes of an HLS master line.
//! Safari refuses an fMP4 HEVC/HDR stream whose `EXT-X-STREAM-INF` lacks them ("Media failed to
//! decode"), so every master the engine writes builds its attributes here, from what the stream
//! really carries after the plan (copy: the source stream; converted: the encoder output).
//! Only pure string building: no probing, no process.

/// The picture of a stream as the master line describes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoOut<'a> {
    /// Probe codec name (`h264`, `hevc`).
    pub codec: &'a str,
    /// Probe profile text (`High`, `Main 10`).
    pub profile: Option<&'a str>,
    /// Probe level: H.264 `40` = 4.0, HEVC `120` = 4.0. Unknown (None, 0, negative): derived from
    /// the picture size.
    pub level: Option<i32>,
    pub bit_depth: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub frame_rate: Option<f64>,
    /// `SDR`, `PQ` or `HLG`; see [`video_range`].
    pub range: Option<&'static str>,
}

/// The audio track as the master line describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioOut<'a> {
    pub codec: &'a str,
    pub profile: Option<&'a str>,
}

fn lc(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// Level to declare when the probe has none: from the picture height (a higher level never makes a
/// decoder refuse a smaller picture).
fn fallback_level(hevc: bool, height: Option<u32>) -> i32 {
    let h = height.unwrap_or(1080);
    match (hevc, h) {
        (true, ..=1080) => 120,
        (true, ..=2160) => 153,
        (true, _) => 180,
        (false, ..=1080) => 40,
        (false, ..=2160) => 51,
        (false, _) => 62,
    }
}

/// RFC 6381 string of a video stream: `avc1.PPCCLL`, `hvc1.<profile>.<compat>.L<level>.B0` or
/// `vp09.<profile>.<level>.<depth>` or `av01.<profile>.<level><tier>.<depth>`.
/// `None` for a codec that has no fMP4 HLS string here (the attribute is then left out).
pub fn video_codec_string(v: &VideoOut) -> Option<String> {
    let profile = lc(v.profile.unwrap_or(""));
    let level = v.level.filter(|l| *l > 0);
    match lc(v.codec).as_str() {
        "h264" | "avc" | "avc1" => {
            let level = level.unwrap_or_else(|| fallback_level(false, v.height));
            let (idc, constraint) = if profile.contains("constrained baseline") {
                (0x42, 0xE0)
            } else if profile.contains("baseline") {
                (0x42, 0x00)
            } else if profile.contains("extended") {
                (0x58, 0x00)
            } else if profile.contains("main") {
                (0x4D, 0x00)
            } else if profile.contains("4:4:4") || profile.contains("444") {
                (0xF4, 0x00)
            } else if profile.contains("4:2:2") || profile.contains("422") {
                (0x7A, 0x00)
            } else if profile.contains("high 10") || profile == "high10" {
                (0x6E, 0x00)
            } else if profile.contains("high") || v.bit_depth.is_none_or(|b| b <= 8) {
                (0x64, 0x00)
            } else {
                (0x6E, 0x00)
            };
            Some(format!("avc1.{idc:02X}{constraint:02X}{:02X}", level & 0xFF).to_ascii_lowercase())
        }
        "hevc" | "h265" => {
            let level = level.unwrap_or_else(|| fallback_level(true, v.height));
            let ten = profile.contains("10") || v.bit_depth.is_some_and(|b| b > 8);
            // general_profile_idc and the bit-reversed compatibility flags: Main 1/6, Main10 2/4.
            let (idc, compat) = if ten { (2, 4) } else { (1, 6) };
            Some(format!("hvc1.{idc}.{compat}.L{level}.B0"))
        }
        "vp9" => {
            let depth = v.bit_depth.filter(|b| *b > 8).unwrap_or(8);
            // Probe profile text is `Profile 0`..`Profile 3`; without it 10-bit means profile 2.
            let idc = profile
                .trim_start_matches("profile")
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= 3)
                .unwrap_or(if depth > 8 { 2 } else { 0 });
            // ffprobe reports no VP9 level: 4.1 covers 1080p60, 5.1 covers 2160p60.
            let level = match v.height.unwrap_or(1080) {
                0..=1080 => 41,
                1081..=2160 => 51,
                _ => 61,
            };
            Some(format!("vp09.{idc:02}.{level}.{depth:02}"))
        }
        "av1" => {
            let depth = v.bit_depth.filter(|b| *b > 8).unwrap_or(8);
            let idc = if profile.contains("professional") {
                2
            } else if profile.contains("high") {
                1
            } else {
                0
            };
            // seq_level_idx: the probe's, else 4.1 (9) for 1080p, 5.1 (13) for 2160p, 6.0 (16) above.
            let level = level.unwrap_or(match v.height.unwrap_or(1080) {
                0..=1080 => 9,
                1081..=2160 => 13,
                _ => 16,
            });
            Some(format!("av01.{idc}.{level:02}M.{depth:02}"))
        }
        _ => None,
    }
}

/// RFC 6381 string of an audio codec as it sits in the fMP4.
pub fn audio_codec_string(a: &AudioOut) -> Option<String> {
    let profile = lc(a.profile.unwrap_or(""));
    Some(
        match lc(a.codec).as_str() {
            "aac" => {
                if profile.contains("he-aacv2") || profile.contains("hev2") {
                    "mp4a.40.29"
                } else if profile.contains("he") {
                    "mp4a.40.5"
                } else {
                    "mp4a.40.2"
                }
            }
            "eac3" => "ec-3",
            "ac3" => "ac-3",
            "mp3" => "mp4a.6b",
            "opus" => "Opus",
            "flac" => "fLaC",
            "alac" => "alac",
            _ => return None,
        }
        .to_owned(),
    )
}

/// `VIDEO-RANGE` value from the transfer characteristic (`smpte2084` PQ, `arib-std-b67` HLG), else
/// from the probe's range label (`hdr10`, `hlg`, `sdr`). `None` when the stream says nothing.
pub fn video_range(transfer: Option<&str>, label: Option<&str>) -> Option<&'static str> {
    match lc(transfer.unwrap_or("")).as_str() {
        "smpte2084" => return Some("PQ"),
        "arib-std-b67" => return Some("HLG"),
        "" | "unknown" | "unspecified" => {}
        _ => return Some("SDR"),
    }
    match lc(label.unwrap_or("")).as_str() {
        "hdr10" | "hdr10plus" | "hdr10+" | "hdr" | "pq" => Some("PQ"),
        "hlg" => Some("HLG"),
        "sdr" => Some("SDR"),
        _ => None,
    }
}

/// The resolved attributes of one master line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MasterAttrs {
    pub codecs: Vec<String>,
    pub resolution: Option<(u32, u32)>,
    pub range: Option<&'static str>,
    pub frame_rate: Option<f64>,
    /// What the stream weighs in bit/s, when that is not up to an encoder's limit for the picture.
    pub weighs: Option<u32>,
}

impl MasterAttrs {
    pub fn new(video: Option<&VideoOut>, audio: Option<&AudioOut>) -> Self {
        let mut m = Self::default();
        // A video codec without a string leaves CODECS out entirely: an audio-only CODECS makes
        // hls.js open no video buffer (sound over a black picture).
        let mut unnamed_video = false;
        if let Some(v) = video {
            match video_codec_string(v) {
                Some(c) => m.codecs.push(c),
                None => unnamed_video = true,
            }
            m.resolution = v.width.zip(v.height).filter(|(w, h)| *w > 0 && *h > 0);
            m.range = v.range;
            m.frame_rate = v.frame_rate.filter(|f| f.is_finite() && *f > 0.0);
        }
        if !unnamed_video {
            m.codecs.extend(audio.and_then(audio_codec_string));
        }
        m
    }

    /// `,CODECS="…",RESOLUTION=WxH,VIDEO-RANGE=…,FRAME-RATE=…` (each part only when known), ready to
    /// append to `#EXT-X-STREAM-INF:…`.
    pub fn suffix(&self) -> String {
        let mut t = String::new();
        if !self.codecs.is_empty() {
            t.push_str(&format!(",CODECS=\"{}\"", self.codecs.join(",")));
        }
        if let Some((w, h)) = self.resolution {
            t.push_str(&format!(",RESOLUTION={w}x{h}"));
        }
        if let Some(r) = self.range {
            t.push_str(&format!(",VIDEO-RANGE={r}"));
        }
        if let Some(f) = self.frame_rate {
            t.push_str(&format!(",FRAME-RATE={f:.3}"));
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v<'a>(codec: &'a str, profile: &'a str, level: i32, depth: u32) -> VideoOut<'a> {
        VideoOut {
            codec,
            profile: Some(profile),
            level: Some(level),
            bit_depth: Some(depth),
            ..Default::default()
        }
    }

    #[test]
    fn hevc_main10_l120() {
        assert_eq!(
            video_codec_string(&v("hevc", "Main 10", 120, 10)).as_deref(),
            Some("hvc1.2.4.L120.B0")
        );
    }

    #[test]
    fn hevc_main_l93() {
        assert_eq!(
            video_codec_string(&v("hevc", "Main", 93, 8)).as_deref(),
            Some("hvc1.1.6.L93.B0")
        );
    }

    #[test]
    fn h264_high_40() {
        assert_eq!(
            video_codec_string(&v("h264", "High", 40, 8)).as_deref(),
            Some("avc1.640028")
        );
    }

    #[test]
    fn unknown_level_comes_from_the_height() {
        let mut x = v("hevc", "Main 10", 0, 10);
        x.height = Some(2160);
        assert_eq!(video_codec_string(&x).as_deref(), Some("hvc1.2.4.L153.B0"));
        let mut y = v("h264", "High", -99, 8);
        y.height = Some(1080);
        assert_eq!(video_codec_string(&y).as_deref(), Some("avc1.640028"));
    }

    #[test]
    fn vp9_strings() {
        let mut x = v("vp9", "Profile 0", -99, 8);
        x.height = Some(1080);
        assert_eq!(video_codec_string(&x).as_deref(), Some("vp09.00.41.08"));
        let mut y = v("vp9", "", 0, 10);
        y.height = Some(2160);
        assert_eq!(video_codec_string(&y).as_deref(), Some("vp09.02.51.10"));
    }

    #[test]
    fn av1_strings() {
        let mut x = v("av1", "Main", 8, 8);
        x.height = Some(1080);
        assert_eq!(video_codec_string(&x).as_deref(), Some("av01.0.08M.08"));
        let mut y = v("av1", "Main", -99, 10);
        y.height = Some(2160);
        assert_eq!(video_codec_string(&y).as_deref(), Some("av01.0.13M.10"));
    }

    #[test]
    fn unnamed_video_drops_the_whole_codecs_attribute() {
        let a = MasterAttrs::new(
            Some(&v("mpeg4", "Simple", 1, 8)),
            Some(&AudioOut {
                codec: "aac",
                profile: None,
            }),
        );
        assert!(a.codecs.is_empty());
    }

    #[test]
    fn codec_without_a_string_is_left_out() {
        assert_eq!(video_codec_string(&v("mpeg4", "Simple", 1, 8)), None);
    }

    #[test]
    fn audio_strings() {
        let a = |c| {
            audio_codec_string(&AudioOut {
                codec: c,
                profile: None,
            })
        };
        assert_eq!(a("eac3").as_deref(), Some("ec-3"));
        assert_eq!(a("ac3").as_deref(), Some("ac-3"));
        assert_eq!(a("aac").as_deref(), Some("mp4a.40.2"));
        assert_eq!(a("truehd"), None);
    }

    #[test]
    fn ranges() {
        assert_eq!(video_range(Some("smpte2084"), None), Some("PQ"));
        assert_eq!(video_range(Some("arib-std-b67"), None), Some("HLG"));
        assert_eq!(video_range(Some("bt709"), None), Some("SDR"));
        assert_eq!(video_range(None, Some("hdr10")), Some("PQ"));
        assert_eq!(video_range(None, None), None);
    }

    #[test]
    fn hevc_pq_copy_suffix() {
        let mut x = v("hevc", "Main 10", 120, 10);
        x.width = Some(1920);
        x.height = Some(1080);
        x.frame_rate = Some(24000.0 / 1001.0);
        x.range = video_range(Some("smpte2084"), None);
        let a = MasterAttrs::new(
            Some(&x),
            Some(&AudioOut {
                codec: "eac3",
                profile: None,
            }),
        );
        assert_eq!(
            a.suffix(),
            ",CODECS=\"hvc1.2.4.L120.B0,ec-3\",RESOLUTION=1920x1080,VIDEO-RANGE=PQ,FRAME-RATE=23.976"
        );
    }

    #[test]
    fn nothing_known_gives_nothing() {
        assert_eq!(MasterAttrs::new(None, None).suffix(), "");
    }
}
