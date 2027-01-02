//! A live channel as HLS: ffmpeg reads the station's bytes from its stdin (it never opens a network
//! address itself) and writes a sliding playlist. The picture is copied; the sound becomes AAC when
//! it is something browsers and Apple's player do not take.

use std::path::Path;
use std::process::{Command, Stdio};

/// Target length of a live segment. Short: the player starts after three of them.
pub const LIVE_SEGMENT_SECS: u32 = 2;
/// Segments the playlist offers (about a minute, so a short network gap loses nothing).
const WINDOW: u32 = 30;
/// Segments kept on disk behind the window, for a request that comes late.
const KEEP_BEHIND: u32 = 5;
/// The playlist and the fMP4 init segment inside the folder of a feed.
pub const LIVE_PLAYLIST: &str = "live.m3u8";
pub const LIVE_INIT: &str = "init.mp4";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePicture {
    /// Radio.
    None,
    Copy {
        /// HEVC needs fMP4 segments and the `hvc1` tag, or Apple's player shows nothing.
        hevc: bool,
    },
    /// Converted to H.264, interlaced pictures deinterlaced (MPEG-2 channels).
    H264,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveSound {
    None,
    Copy,
    /// AAC stereo.
    Aac,
}

/// The graphics card that converts the picture, and what it was proven to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveCard {
    pub hw: crate::argv::Hw,
    pub device: std::path::PathBuf,
    /// It reads this channel's picture and deinterlaces it; else the CPU does both.
    pub whole: bool,
    pub low_power: bool,
}

/// What a converted picture may weigh at most.
const CARD_BITRATE: u32 = 7_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSpec {
    pub picture: LivePicture,
    pub sound: LiveSound,
    /// The PIDs of the chosen tracks in a transport stream; `None` = the first of the kind.
    pub video_pid: Option<u16>,
    pub audio_pid: Option<u16>,
    /// The input is an MPEG transport stream (else ffmpeg finds out, fMP4 segments).
    pub ts: bool,
    /// Number of the first segment; `None` continues the playlist that is there, behind a
    /// discontinuity mark.
    pub first_segment: Option<u64>,
    /// Converts on this card; `None`: on the CPU.
    pub card: Option<LiveCard>,
}

impl LiveSpec {
    fn fmp4(&self) -> bool {
        self.picture == (LivePicture::Copy { hevc: true })
    }
}

/// The arguments, for a process whose working folder is the feed's own folder.
pub fn build_live_argv(s: &LiveSpec) -> Vec<String> {
    let mut a: Vec<String> = [
        "-hide_banner",
        "-nostats",
        "-loglevel",
        "warning",
        "-y",
        "-fflags",
        "+genpts+discardcorrupt",
        // A transport stream has no header, so ffmpeg reads up to this much before it starts. The
        // tracks are known already; two seconds are enough for the picture's size.
        "-probesize",
        "5M",
        "-analyzeduration",
        "2M",
        "-protocol_whitelist",
        "pipe,file",
    ]
    .map(str::to_owned)
    .to_vec();
    let mut push = |x: &[&str]| a.extend(x.iter().map(|s| (*s).to_owned()));
    if s.ts {
        push(&["-f", "mpegts"]);
    }
    let text = |v: Vec<std::ffi::OsString>| -> Vec<String> {
        v.iter().map(|x| x.to_string_lossy().into_owned()).collect()
    };
    let card = s.card.as_ref().filter(|_| s.picture == LivePicture::H264);
    if let Some(c) = card {
        let mut v = Vec::new();
        crate::argv::hw_input_args(c.hw, &c.device, c.whole, &mut v);
        push(&text(v).iter().map(String::as_str).collect::<Vec<_>>());
    }
    push(&["-i", "pipe:0"]);
    let track = |pid: Option<u16>, first: &str| {
        pid.map_or_else(|| first.to_owned(), |p| format!("0:i:{p}"))
    };
    if s.picture != LivePicture::None {
        push(&["-map", &track(s.video_pid, "0:v:0")]);
    }
    if s.sound != LiveSound::None {
        push(&["-map", &track(s.audio_pid, "0:a:0")]);
    }
    push(&["-sn", "-dn", "-map_metadata", "-1"]);
    match s.picture {
        LivePicture::None => {}
        LivePicture::Copy { hevc } => {
            push(&["-c:v", "copy"]);
            if hevc {
                push(&["-tag:v", "hvc1"]);
            }
        }
        LivePicture::H264 if card.is_some() => {
            let mut v = Vec::new();
            if let Some(c) = card {
                let e = crate::chain::Enc {
                    decode: c.whole,
                    deinterlace: true,
                    low_power: c.low_power,
                    ..crate::chain::Enc::plain(c.hw, CARD_BITRATE)
                };
                crate::chain::encode_args(&e, &mut v);
            }
            push(&text(v).iter().map(String::as_str).collect::<Vec<_>>());
        }
        LivePicture::H264 => {
            push(&[
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "21",
                "-maxrate",
                "8M",
                "-bufsize",
                "16M",
                "-pix_fmt",
                "yuv420p",
                "-vf",
                "bwdif=mode=send_frame:deint=interlaced",
                "-force_key_frames",
                &format!("expr:gte(t,n_forced*{LIVE_SEGMENT_SECS})"),
            ]);
        }
    }
    match s.sound {
        LiveSound::None => {}
        LiveSound::Copy => push(&["-c:a", "copy"]),
        // `async=1` fills gaps and drops overlaps, so the sound stays on the picture for hours.
        LiveSound::Aac => push(&[
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-b:a",
            "160k",
            "-af",
            "aresample=async=1",
        ]),
    }
    push(&[
        "-f",
        "hls",
        "-hls_time",
        &LIVE_SEGMENT_SECS.to_string(),
        "-hls_list_size",
        &WINDOW.to_string(),
        "-hls_delete_threshold",
        &KEEP_BEHIND.to_string(),
    ]);
    // `omit_endlist`: a station that breaks off is not over, the feed connects again.
    let flags = "delete_segments+omit_endlist+program_date_time+temp_file";
    match s.first_segment {
        Some(n) => push(&["-hls_flags", flags, "-start_number", &n.to_string()]),
        // Only now: ffmpeg marks a break even when there is nothing to continue.
        None => push(&["-hls_flags", &format!("{flags}+append_list")]),
    }
    if s.fmp4() {
        push(&[
            "-hls_segment_type",
            "fmp4",
            // As in `ladder.rs`: picture and sound stay together in players that read no edit list.
            "-hls_segment_options",
            "use_editlist=0",
            "-hls_fmp4_init_filename",
            LIVE_INIT,
            "-hls_segment_filename",
            "s%d.m4s",
        ]);
    } else {
        push(&["-hls_segment_filename", "s%d.ts"]);
    }
    push(&[LIVE_PLAYLIST]);
    a
}

/// The command for a feed: own process group, input from a pipe, messages into `ffmpeg.log`.
pub fn live_command(ffmpeg: &Path, dir: &Path, s: &LiveSpec) -> std::io::Result<Command> {
    let log = std::fs::File::create(dir.join("ffmpeg.log"))?;
    let mut c = Command::new(ffmpeg);
    c.args(build_live_argv(s))
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    Ok(c)
}

/// Is this a file a feed serves (`s12.ts`, `s12.m4s`, `init.mp4`)? Anything else never becomes a path.
pub fn is_live_file(name: &str) -> bool {
    name == LIVE_INIT
        || name
            .strip_prefix('s')
            .and_then(|n| n.strip_suffix(".ts").or_else(|| n.strip_suffix(".m4s")))
            .is_some_and(|n| {
                !n.is_empty() && n.len() <= 12 && n.bytes().all(|b| b.is_ascii_digit())
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_feeds_own_files_have_a_name() {
        for ok in ["s0.ts", "s1766400000.m4s", "init.mp4"] {
            assert!(is_live_file(ok), "{ok}");
        }
        for bad in [
            "s.ts",
            "../s1.ts",
            "s1.ts/..",
            "ffmpeg.log",
            "live.m3u8",
            "s-1.ts",
            "s1.mp4",
        ] {
            assert!(!is_live_file(bad), "{bad}");
        }
    }

    #[test]
    fn ffmpeg_reads_only_the_pipe_and_leaves_the_picture_alone() {
        let spec = LiveSpec {
            picture: LivePicture::Copy { hevc: false },
            sound: LiveSound::Aac,
            video_pid: Some(0x101),
            audio_pid: Some(0x102),
            ts: true,
            first_segment: Some(7),
            card: None,
        };
        let a = build_live_argv(&spec).join(" ");
        assert!(
            a.contains("-f mpegts -i pipe:0 -map 0:i:257 -map 0:i:258"),
            "{a}"
        );
        assert!(a.contains("-c:v copy -c:a aac -ac 2"), "{a}");
        assert!(a.contains("-protocol_whitelist pipe,file"));
        assert_eq!(a.matches("-i ").count(), 1);
    }

    /// An MPEG-2 channel kept a small server's processor busy the whole evening with a picture its graphics chip
    /// converts beside everything else.
    #[test]
    fn a_proven_card_converts_the_picture() {
        let mut spec = LiveSpec {
            picture: LivePicture::H264,
            sound: LiveSound::Aac,
            video_pid: None,
            audio_pid: None,
            ts: true,
            first_segment: Some(7),
            card: Some(LiveCard {
                hw: crate::argv::Hw::Qsv,
                device: "/dev/dri/renderD128".into(),
                whole: true,
                low_power: true,
            }),
        };
        let a = build_live_argv(&spec).join(" ");
        assert!(
            a.contains("-hwaccel_output_format qsv -i pipe:0")
                && a.contains(
                    "-vf deinterlace_qsv=mode=advanced,vpp_qsv=format=nv12 -c:v h264_qsv"
                )
                && a.contains("-low_power 1")
                && !a.contains("libx264")
                && !a.contains("bwdif"),
            "{a}"
        );
        // It only writes: the CPU reads and deinterlaces.
        if let Some(c) = &mut spec.card {
            c.whole = false;
        }
        let a = build_live_argv(&spec).join(" ");
        assert!(
            a.contains("bwdif") && a.contains("hwupload") && a.contains("h264_qsv"),
            "{a}"
        );
        assert!(!a.contains("-hwaccel "), "{a}");
        spec.card = None;
        assert!(build_live_argv(&spec).join(" ").contains("libx264"));
    }
}
