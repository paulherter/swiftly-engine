//! argv snapshots: no request string ever reaches the vector (SEC-27, SEC-29, FF-11).
use std::path::PathBuf;

use engine_ffmpeg::AssBurn;
use engine_ffmpeg::ToneMap;
use engine_ffmpeg::argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv, build_probe_argv};

fn spec(video: VideoMode, audio: AudioMode, hw: Hw, input: &str) -> JobSpec {
    JobSpec {
        input: PathBuf::from(input),
        video,
        audio,
        audio_pos: 1,
        start_segment: 3,
        start_time: 18.0,
        cuts: vec![6.0, 12.5],
        hw,
        hw_device: PathBuf::from("/dev/dri/renderD128"),
        out_dir: PathBuf::from("/cache/transcodes/abc"),
        burn_sub: None,
        burn_size: None,
        hw_decode: false,
        hw_overlay: false,
        hw_deinterlace: false,
        tone: None,
        low_power: false,
        ass: None,
        deinterlace: false,
        cpu: Default::default(),
    }
}

fn line(s: &JobSpec) -> String {
    build_argv(s)
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 8 and 4 Mbit/s gave the very same 6.1 Mbit/s on an Intel N100: the chip drops `-maxrate` when no
/// `-b:v` stands beside it.
#[test]
fn the_limit_reaches_the_graphics_chip() {
    for (hw, max, avg) in [
        (Hw::Qsv, 7_744_000, "6969600"),
        (Hw::Qsv, 3_744_000, "3369600"),
        (Hw::Vaapi, 3_744_000, "3369600"),
        (Hw::Nvenc, 3_744_000, "3369600"),
    ] {
        for video in [
            VideoMode::H264 {
                max_bitrate: max,
                max_height: None,
            },
            VideoMode::Hevc {
                max_bitrate: max,
                max_height: None,
                ten_bit: false,
            },
        ] {
            let l = line(&spec(video, AudioMode::Copy, hw, "/m/a.mkv"));
            assert!(l.contains(&format!("-b:v {avg} -maxrate {max} ")), "{l}");
            assert_eq!(l.contains("-rc_mode VBR"), hw == Hw::Vaapi, "{l}");
        }
    }
}

/// HW-2: the chain that ran on an AMD RX 9070 (VAAPI): decode, scale and encode stay in video
/// memory. An HDR source without a GPU tone mapper is read and made smaller there too; only the small
/// picture comes down for the CPU filter and goes up again for the encode.
#[test]
fn vaapi_full_gpu_chain_and_cpu_tonemap_fallback() {
    let h = VideoMode::H264 {
        max_bitrate: 3_000_000,
        max_height: Some(720),
    };
    let mut s = spec(h, AudioMode::Copy, Hw::Vaapi, "/m/a.mkv");
    s.hw_decode = true;
    let l = line(&s);
    for want in [
        "-hwaccel vaapi -hwaccel_device va -hwaccel_output_format vaapi",
        "-vf scale_vaapi=w=-2:h=720:format=nv12",
        "-c:v h264_vaapi",
    ] {
        assert!(l.contains(want), "{want} in {l}");
    }
    s.tone = Some(ToneMap::Zscale);
    let l = line(&s);
    assert!(!l.contains("-hwaccel ") && !l.contains("hwdownload"), "{l}");
    assert!(
        l.contains("-vf scale=-2:720,zscale=") && l.contains("format=nv12,hwupload"),
        "{l}"
    );
    assert!(l.contains("-c:v h264_vaapi -color_primaries bt709"), "{l}");
}

#[test]
fn copy_snapshot() {
    let l = line(&spec(
        VideoMode::Copy { hevc: true },
        AudioMode::Copy,
        Hw::None,
        "/m/a.mkv",
    ));
    assert_eq!(
        l,
        "-nostdin -hide_banner -nostats -progress pipe:1 -loglevel error -protocol_whitelist file,pipe -format_whitelist matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,mpegts,mpeg,ogg,flac,mp3,wav,aac,ac3,eac3,dts,asf,flv,h264,hevc -ss 18.100 -noaccurate_seek -copyts -i file:/m/a.mkv -map 0:v:0 -map 0:a:1? -sn -dn -map_metadata -1 -map_chapters -1 -c:v copy -bsf:v hevc_mp4toannexb -tag:v hvc1 -c:a copy -ss 17.850 -output_ts_offset 17.850 -f segment -segment_times 6.000,12.500 -segment_start_number 3 -segment_format mp4 -segment_format_options movflags=+frag_keyframe+empty_moov+delay_moov+default_base_moof+cmaf+frag_discont -reset_timestamps 0 /cache/transcodes/abc/%d.m4s"
    );
}

#[test]
fn a_copy_restart_drops_packets_before_the_segment_start() {
    // A sparse MKV index lands the demuxer on an earlier keyframe; without the output `-ss` the
    // first segment started 1-2 s before its playlist time (measured on Adults, segment 150).
    let j = spec(
        VideoMode::Copy { hevc: true },
        AudioMode::Copy,
        Hw::None,
        "/m/a.mkv",
    );
    let l = line(&j);
    let i = l.find(" -i ").expect("input");
    let tail = &l[i..];
    let want = format!(
        "-ss {:.3} -output_ts_offset {:.3}",
        j.start_time - 0.15,
        j.start_time - 0.15
    );
    assert!(tail.contains(&want), "{l}");
    assert!(l[..i].contains("-copyts"), "{l}");
}

#[test]
fn a_re_encode_seeks_exactly_and_needs_no_trim() {
    let l = line(&spec(
        VideoMode::H264 {
            max_bitrate: 4_000_000,
            max_height: Some(720),
        },
        AudioMode::Aac {
            channels: 2,
            bitrate: 128_000,
            max_rate: None,
        },
        Hw::None,
        "/m/a.mkv",
    ));
    assert!(!l.contains("-copyts"), "{l}");
    assert_eq!(l.matches(" -ss ").count(), 1, "{l}");
}

#[test]
fn every_mode_has_the_guards() {
    for hw in [Hw::None, Hw::Qsv, Hw::Vaapi] {
        for (v, a) in [
            (VideoMode::Copy { hevc: false }, AudioMode::Copy),
            (
                VideoMode::Copy { hevc: false },
                AudioMode::Aac {
                    channels: 2,
                    bitrate: 128_000,
                    max_rate: None,
                },
            ),
            (
                VideoMode::H264 {
                    max_bitrate: 4_000_000,
                    max_height: Some(720),
                },
                AudioMode::Aac {
                    channels: 6,
                    bitrate: 256_000,
                    max_rate: None,
                },
            ),
        ] {
            let l = line(&spec(v, a, hw, "/m/a.mkv"));
            assert!(l.contains("-protocol_whitelist file,pipe"), "{l}");
            assert!(l.contains("-format_whitelist "), "{l}");
            assert!(l.contains("-nostdin"), "{l}");
            assert!(l.contains("-i file:/m/a.mkv"), "{l}");
            assert!(!l.contains("-i /m"), "{l}");
        }
    }
}

#[test]
fn encoder_choice_follows_hw_only_for_h264() {
    let h = VideoMode::H264 {
        max_bitrate: 4_000_000,
        max_height: None,
    };
    assert!(line(&spec(h, AudioMode::Copy, Hw::None, "/m/a.mkv")).contains("libx264"));
    let q = line(&spec(h, AudioMode::Copy, Hw::Qsv, "/m/a.mkv"));
    assert!(q.contains("h264_qsv") && q.contains("qsv=qs@va"), "{q}");
    let v = line(&spec(h, AudioMode::Copy, Hw::Vaapi, "/m/a.mkv"));
    assert!(
        v.contains("h264_vaapi") && v.contains("-init_hw_device vaapi=va:/dev/dri/renderD128"),
        "{v}"
    );
    // copy never touches a device
    assert!(
        !line(&spec(
            VideoMode::Copy { hevc: false },
            AudioMode::Copy,
            Hw::Qsv,
            "/m/a.mkv"
        ))
        .contains("qsv")
    );
}

#[test]
fn numbers_are_clamped() {
    let l = line(&spec(
        VideoMode::H264 {
            max_bitrate: u32::MAX,
            max_height: Some(1_000_000),
        },
        AudioMode::Aac {
            channels: 200,
            bitrate: 1,
            max_rate: None,
        },
        Hw::None,
        "/m/a.mkv",
    ));
    assert!(l.contains("-maxrate 200000000"), "{l}");
    assert!(l.contains("scale=-2:7680"), "{l}");
    assert!(l.contains("-ac 8") && l.contains("-b:a 32000"), "{l}");
}

#[test]
fn hostile_file_names_stay_one_file_argument() {
    for name in [
        "/m/-i http:..x.mkv",
        "/m/concat:a|b.mkv",
        "/m/x;-vf evil.mkv",
        "/m/line\nbreak.mkv",
    ] {
        let a = build_argv(&spec(
            VideoMode::Copy { hevc: false },
            AudioMode::Copy,
            Hw::None,
            name,
        ));
        let want = format!("file:{name}");
        assert_eq!(a.iter().filter(|x| x.to_string_lossy() == want).count(), 1);
        let p = build_probe_argv(&PathBuf::from(name));
        assert!(p.iter().any(|x| x.to_string_lossy() == want));
        assert!(p.iter().any(|x| x == "-protocol_whitelist"));
    }
}

#[test]
fn an_image_subtitle_is_burned_in_only_for_an_encode() {
    let enc = VideoMode::H264 {
        max_bitrate: 4_000_000,
        max_height: Some(720),
    };
    for hw in [Hw::None, Hw::Qsv, Hw::Vaapi] {
        let mut s = spec(enc, AudioMode::Copy, hw, "/m/a.mkv");
        s.burn_sub = Some(2);
        s.burn_size = Some((1920, 1080));
        let l = line(&s);
        assert!(
            l.contains("-filter_complex [0:s:2]scale=1920:1080[sub];[0:v:0][sub]overlay=eof_action=pass[o];[o]"),
            "{l}"
        );
        assert!(l.contains("-map [v]") && !l.contains(" -vf "), "{l}");
        // Burn-in uses stream indices only: no path, no `subtitles=` file filter.
        let g = l
            .split("-filter_complex ")
            .nth(1)
            .and_then(|r| r.split(' ').next())
            .unwrap();
        assert!(
            !g.contains('/')
                && !g.contains('\\')
                && !g.contains("subtitles=")
                && !g.contains("filename"),
            "{g}"
        );
    }
    // Copy cannot burn: the request is ignored, nothing about subtitles reaches the argv.
    let mut s = spec(
        VideoMode::Copy { hevc: false },
        AudioMode::Copy,
        Hw::None,
        "/m/a.mkv",
    );
    s.burn_sub = Some(2);
    let l = line(&s);
    assert!(l.contains("-map 0:v:0") && !l.contains("overlay"), "{l}");
    // No request, no burn-in.
    let l = line(&spec(enc, AudioMode::Copy, Hw::None, "/m/a.mkv"));
    assert!(!l.contains("overlay") && l.contains("-vf "), "{l}");
}

mod hw_decode {
    use super::*;
    use proptest::prelude::*;

    fn heavy(h: Option<u32>) -> VideoMode {
        VideoMode::H264 {
            max_bitrate: 4_000_000,
            max_height: h,
        }
    }

    #[test]
    fn gpu_decode_keeps_frames_on_the_gpu_and_scales_there() {
        for (hw, dec, scale) in [
            (
                Hw::Qsv,
                "-hwaccel vaapi",
                "-vf hwmap,format=qsv,vpp_qsv=w=-1:h=1080:format=nv12",
            ),
            (
                Hw::Vaapi,
                "-hwaccel vaapi",
                "scale_vaapi=w=-2:h=1080:format=nv12",
            ),
        ] {
            let mut s = spec(heavy(Some(1080)), AudioMode::Copy, hw, "/m/a.mkv");
            s.hw_decode = true;
            let l = line(&s);
            assert!(
                l.contains(dec) && l.contains("-hwaccel_output_format"),
                "{l}"
            );
            assert!(l.contains(scale), "{l}");
            assert!(
                !l.contains("hwupload") && !l.contains("scale=-2"),
                "no CPU round trip: {l}"
            );
            // the device options come before the input
            assert!(
                l.find("-hwaccel").unwrap() < l.find("-i file:").unwrap(),
                "{l}"
            );
        }
    }

    #[test]
    fn quick_sync_reads_from_the_start_and_vaapi_after_a_jump() {
        let mut s = spec(heavy(Some(720)), AudioMode::Copy, Hw::Qsv, "/m/a.mkv");
        s.hw_decode = true;
        s.start_time = 0.0;
        s.start_segment = 0;
        let l = line(&s);
        assert!(l.contains("-hwaccel qsv") && !l.contains("hwmap"), "{l}");
        s.start_time = 8.0;
        s.start_segment = 4;
        let l = line(&s);
        assert!(
            l.contains("-hwaccel vaapi -hwaccel_device va -hwaccel_output_format vaapi")
                && l.contains("-vf hwmap,format=qsv,vpp_qsv=")
                && l.contains("-c:v h264_qsv")
                && !l.contains("-hwaccel qsv"),
            "{l}"
        );
    }

    #[test]
    fn an_interlaced_source_is_deinterlaced_first_on_the_cpu_and_a_copy_never() {
        let mut s = spec(heavy(Some(576)), AudioMode::Copy, Hw::None, "/m/a.mpg");
        s.deinterlace = true;
        let l = line(&s);
        assert!(
            l.contains("-vf bwdif=mode=send_frame:parity=auto:deint=interlaced,scale=-2:576,"),
            "{l}"
        );
        // GPU decode is off for it: the frames come down to the CPU filter.
        let mut g = spec(heavy(Some(576)), AudioMode::Copy, Hw::Vaapi, "/m/a.mpg");
        g.hw_decode = true;
        g.deinterlace = true;
        let l = line(&g);
        assert!(!l.contains("-hwaccel ") && l.contains("bwdif="), "{l}");
        // A progressive source has no bwdif.
        let p = spec(heavy(Some(576)), AudioMode::Copy, Hw::None, "/m/a.mpg");
        assert!(!line(&p).contains("bwdif"));
        // Copy: no filter at all.
        let mut c = spec(
            VideoMode::Copy { hevc: false },
            AudioMode::Copy,
            Hw::None,
            "/m/a.mpg",
        );
        c.deinterlace = true;
        assert!(!line(&c).contains("bwdif") && !line(&c).contains("-vf"));
    }

    #[test]
    fn software_decode_stays_the_default_and_burn_in_forces_it() {
        for hw in [Hw::Qsv, Hw::Vaapi] {
            let s = spec(heavy(Some(720)), AudioMode::Copy, hw, "/m/a.mkv");
            let l = line(&s);
            assert!(
                !l.contains("-hwaccel") && l.contains("hwupload") && l.contains("scale=-2:720"),
                "{l}"
            );
            // A burned-in subtitle overlays on the CPU: never GPU decode, even when asked.
            let mut b = spec(heavy(None), AudioMode::Copy, hw, "/m/a.mkv");
            b.hw_decode = true;
            b.burn_sub = Some(2);
            let l = line(&b);
            assert!(
                !l.contains("-hwaccel") && l.contains("overlay") && l.contains("hwupload"),
                "{l}"
            );
        }
    }

    #[test]
    fn no_gpu_means_no_gpu_option_even_when_decode_is_requested() {
        let mut s = spec(heavy(Some(720)), AudioMode::Copy, Hw::None, "/m/a.mkv");
        s.hw_decode = true;
        let l = line(&s);
        assert!(
            l.contains("libx264")
                && !l.contains("hwaccel")
                && !l.contains("_vaapi")
                && !l.contains("_qsv"),
            "{l}"
        );
    }

    proptest! {
        // Whatever the mix, an encode always has exactly one video encoder, a software path has
        // no GPU words, and a GPU decode never carries the CPU scaler or an upload.
        #[test]
        fn the_video_path_is_always_coherent(
            hw in prop::sample::select(vec![Hw::None, Hw::Qsv, Hw::Vaapi]),
            dec in any::<bool>(),
            burn in prop::option::of(0u32..300),
            h in prop::option::of(0u32..20_000),
            br in any::<u32>(),
        ) {
            let mut s = spec(VideoMode::H264 { max_bitrate: br, max_height: h }, AudioMode::Copy, hw, "/m/a.mkv");
            s.hw_decode = dec;
            s.burn_sub = burn;
            let l = line(&s);
            let encoders = ["libx264", "h264_qsv", "h264_vaapi"].iter().filter(|e| l.contains(**e)).count();
            prop_assert_eq!(encoders, 1, "{}", l);
            if hw == Hw::None {
                prop_assert!(!l.contains("hwaccel") && !l.contains("hwupload") && !l.contains("init_hw_device"), "{}", l);
            }
            let gpu_decode = l.contains("-hwaccel ");
            prop_assert_eq!(gpu_decode, hw != Hw::None && dec && burn.is_none(), "{}", l);
            if gpu_decode {
                prop_assert!(!l.contains("hwupload") && !l.contains(" scale=") && !l.contains(",scale="), "{}", l);
            }
        }
    }
}

mod tc3 {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use proptest::prelude::*;

    fn h264(h: Option<u32>) -> VideoMode {
        VideoMode::H264 {
            max_bitrate: 8_000_000,
            max_height: h,
        }
    }

    fn hevc(h: Option<u32>, ten_bit: bool) -> VideoMode {
        VideoMode::Hevc {
            max_bitrate: 8_000_000,
            max_height: h,
            ten_bit,
        }
    }

    fn vf(s: &JobSpec) -> String {
        let l = line(s);
        let i = l
            .find("-vf ")
            .or_else(|| l.find("-filter_complex "))
            .expect("a filter");
        let rest = &l[i..];
        rest.split(' ').nth(1).unwrap().to_owned()
    }

    #[test]
    fn tone_map_chains_snapshot() {
        let cases = [
            (
                Hw::Vaapi,
                ToneMap::Vaapi,
                true,
                "scale_vaapi=w=-2:h=1080,tonemap_vaapi=format=nv12:p=bt709:t=bt709:m=bt709",
            ),
            (
                Hw::Qsv,
                ToneMap::QsvVpp,
                true,
                "hwmap,format=qsv,vpp_qsv=w=-1:h=1080:format=p010,vpp_qsv=format=nv12:tonemap=1:out_color_matrix=bt709:out_color_primaries=bt709:out_color_transfer=bt709",
            ),
            (
                Hw::Vaapi,
                ToneMap::OpenCl,
                true,
                "scale_vaapi=w=-2:h=1080,hwmap=derive_device=opencl,tonemap_opencl=tonemap=hable:desat=0:peak=100:format=nv12:p=bt709:t=bt709:m=bt709,hwmap=derive_device=vaapi:reverse=1:extra_hw_frames=16,format=vaapi",
            ),
            (
                Hw::Vaapi,
                ToneMap::Placebo,
                true,
                "hwmap=derive_device=vulkan,format=vulkan,libplacebo=w=-2:h=1080:format=nv12:tonemapping=bt.2390:peak_detect=0:upscaler=bilinear:downscaler=bilinear:colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv,hwmap=derive_device=drm,format=drm_prime,hwmap=derive_device=vaapi,format=vaapi",
            ),
            // Software decode, upload, GPU tone mapping.
            (
                Hw::Vaapi,
                ToneMap::Vaapi,
                false,
                "scale=-2:1080,format=p010,hwupload,tonemap_vaapi=format=nv12:p=bt709:t=bt709:m=bt709",
            ),
            (
                Hw::None,
                ToneMap::Tonemapx,
                false,
                "scale=-2:1080,tonemapx=tonemap=bt2390:desat=0:peak=100:p=bt709:t=bt709:m=bt709:format=yuv420p,format=yuv420p",
            ),
            (
                Hw::None,
                ToneMap::Zscale,
                false,
                "scale=-2:1080,zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0:peak=100,zscale=t=bt709:m=bt709:r=tv,format=yuv420p,format=yuv420p",
            ),
        ];
        for (hw, t, dec, want) in cases {
            let mut s = spec(h264(Some(1080)), AudioMode::Copy, hw, "/m/a.mkv");
            s.hw_decode = dec;
            s.tone = Some(t);
            assert_eq!(vf(&s), want, "{hw:?} {t:?}");
            assert_eq!(line(&s).contains("-hwaccel "), dec, "{hw:?} {t:?}");
        }
    }

    /// A card without its own way for HDR leaves the film to the CPU, also when the picture gets smaller.
    #[test]
    fn a_cpu_tone_map_stays_with_the_software_decoder() {
        for height in [None, Some(1080)] {
            for hw in [Hw::Vaapi, Hw::Qsv, Hw::Nvenc] {
                let mut s = spec(h264(height), AudioMode::Copy, hw, "/m/a.mkv");
                s.hw_decode = true;
                s.tone = Some(ToneMap::Tonemapx);
                let l = line(&s);
                assert!(!l.contains("-hwaccel ") && !l.contains("hwdownload"), "{l}");
            }
        }
    }

    #[test]
    fn a_gpu_filter_on_the_wrong_encoder_becomes_the_cpu_filter() {
        let mut s = spec(h264(None), AudioMode::Copy, Hw::None, "/m/a.mkv");
        s.tone = Some(ToneMap::Vaapi);
        let l = line(&s);
        assert!(
            l.contains("zscale") && !l.contains("tonemap_vaapi") && !l.contains("-hwaccel"),
            "{l}"
        );
        let mut s = spec(h264(None), AudioMode::Copy, Hw::Qsv, "/m/a.mkv");
        s.tone = Some(ToneMap::Vaapi);
        s.hw_decode = true;
        let l = line(&s);
        assert!(
            !l.contains("tonemap_vaapi") && !l.contains("-hwaccel "),
            "{l}"
        );
    }

    #[test]
    fn hevc_ten_bit_and_low_power() {
        let mut s = spec(hevc(Some(1080), true), AudioMode::Copy, Hw::Qsv, "/m/a.mkv");
        s.low_power = true;
        let l = line(&s);
        assert!(
            l.contains("-c:v hevc_qsv -preset veryfast -low_power 1"),
            "{l}"
        );
        assert!(l.contains("-profile:v main10 -tag:v hvc1"), "{l}");
        assert!(l.contains("format=p010,hwupload=extra_hw_frames=64"), "{l}");
        let s8 = spec(hevc(None, false), AudioMode::Copy, Hw::Vaapi, "/m/a.mkv");
        let l = line(&s8);
        assert!(
            l.contains("-c:v hevc_vaapi") && !l.contains("main10") && !l.contains("low_power"),
            "{l}"
        );
        let l = line(&spec(
            hevc(None, true),
            AudioMode::Copy,
            Hw::None,
            "/m/a.mkv",
        ));
        assert!(
            l.contains("libx265") && l.contains("format=yuv420p10le"),
            "{l}"
        );
    }

    #[test]
    fn styled_subtitles_burn_on_the_cpu_with_fixed_names() {
        let mut s = spec(
            h264(Some(720)),
            AudioMode::Copy,
            Hw::Vaapi,
            "/m/it's [a].mkv",
        );
        s.hw_decode = true;
        s.ass = Some(AssBurn { sub_pos: 2 });
        s.tone = Some(ToneMap::Vaapi);
        let l = line(&s);
        assert!(!l.contains("-hwaccel "), "{l}");
        let v = vf(&s);
        assert!(v.starts_with("zscale="), "{v}");
        assert!(
            v.contains(
                ",setpts=PTS+18.000/TB,subtitles=filename=src.mkv:si=2:fontsdir=fonts,setpts=PTS-18.000/TB,scale=-2:720,format=nv12,hwupload"
            ),
            "{v}"
        );
        assert!(
            !l.contains("it's") || l.contains("file:/m/it's [a].mkv"),
            "{l}"
        );
        // The media path appears once, only as the `file:` input.
        assert_eq!(l.matches("[a]").count(), 1, "{l}");
    }

    #[test]
    fn styled_subtitles_keep_the_film_time_after_a_seek() {
        let mut s = spec(h264(Some(720)), AudioMode::Copy, Hw::None, "/m/a.mkv");
        s.ass = Some(AssBurn { sub_pos: 0 });
        s.start_time = 0.0;
        assert!(!vf(&s).contains("setpts"), "{}", vf(&s));
        s.start_time = 1200.0;
        let v = vf(&s);
        assert!(
            v.contains("setpts=PTS+1200.000/TB,subtitles=filename=src.mkv:si=0:fontsdir=fonts,setpts=PTS-1200.000/TB,scale="),
            "{v}"
        );
    }

    #[test]
    fn image_burn_with_tone_mapping_maps_first() {
        let mut s = spec(h264(Some(720)), AudioMode::Copy, Hw::None, "/m/a.mkv");
        s.burn_sub = Some(1);
        s.tone = Some(ToneMap::Tonemapx);
        let v = vf(&s);
        assert!(
            v.starts_with("[0:s:1]null[sub];[0:v:0]tonemapx=") && v.contains("[t];[t][sub]overlay"),
            "{v}"
        );
    }

    #[test]
    fn nvenc_argv_snapshot() {
        let mut s = spec(h264(Some(1080)), AudioMode::Copy, Hw::Nvenc, "/m/a.mkv");
        s.hw_decode = true;
        let l = line(&s);
        assert!(l.contains("-init_hw_device cuda=cu -filter_hw_device cu -hwaccel cuda -hwaccel_device cu -hwaccel_output_format cuda"), "{l}");
        assert!(
            l.contains("-vf scale_cuda=w=-2:h=1080:format=nv12 -c:v h264_nvenc -preset p4"),
            "{l}"
        );
        s.tone = Some(ToneMap::Cuda);
        assert!(vf(&s).starts_with("scale_cuda=w=-2:h=1080,tonemap_cuda=format=nv12:p=bt709:t=bt709:m=bt709:tonemap=bt2390:peak=100:desat=0"), "{}", vf(&s));
        let mut s = spec(hevc(None, true), AudioMode::Copy, Hw::Nvenc, "/m/a.mkv");
        let l = line(&s);
        assert!(
            l.contains("format=p010le,hwupload_cuda")
                && l.contains("-c:v hevc_nvenc -preset p4 -profile:v main10 -tag:v hvc1"),
            "{l}"
        );
        s.hw_decode = true;
        assert!(line(&s).contains("scale_cuda=format=p010le"));
    }

    /// Well formed: balanced brackets, no empty filter, no doubled commas, labels used once.
    fn well_formed(g: &str) {
        assert!(
            !g.is_empty()
                && !g.starts_with(',')
                && !g.ends_with(',')
                && !g.contains(",,")
                && !g.contains(";;"),
            "{g}"
        );
        assert_eq!(g.matches('[').count(), g.matches(']').count(), "{g}");
        assert!(g.split([',', ';']).all(|f| !f.trim().is_empty()), "{g}");
    }

    proptest! {
        #[test]
        fn the_graph_is_well_formed_and_carries_no_user_text(
            hw in prop::sample::select(vec![Hw::None, Hw::Qsv, Hw::Vaapi, Hw::Nvenc]),
            tone in prop::option::of(prop::sample::select(vec![
                ToneMap::Vaapi, ToneMap::QsvVpp, ToneMap::OpenCl, ToneMap::Placebo, ToneMap::Cuda, ToneMap::Tonemapx, ToneMap::Zscale])),
            dec in any::<bool>(),
            burn in prop::option::of(0u32..300),
            ass in prop::option::of(0u32..300),
            hevc_ten in prop::option::of(any::<bool>()),
            lp in any::<bool>(),
            h in prop::option::of(0u32..20_000),
            name in "[ -~]{1,40}",
        ) {
            let video = match hevc_ten {
                Some(t) => hevc(h, t),
                None => h264(h),
            };
            let mut s = spec(video, AudioMode::Copy, hw, &format!("/m/{name}.mkv"));
            s.hw_decode = dec;
            s.tone = tone;
            s.low_power = lp;
            s.burn_sub = burn;
            s.ass = if burn.is_none() { ass.map(|n| AssBurn { sub_pos: n }) } else { None };
            let args = build_argv(&s);
            let l = line(&s);
            well_formed(&vf(&s).replace(';', ","));
            // The name only ever shows up in the `file:` input argument.
            let file_arg = format!("file:/m/{name}.mkv");
            for a in &args {
                let a = a.to_string_lossy();
                if a != file_arg {
                    prop_assert!(!a.contains("/m/"), "{}", l);
                }
            }
            // A burn-in always means software frames; a software chain never names a GPU filter
            // of another encoder.
            if burn.is_some() || s.ass.is_some() {
                prop_assert!(!l.contains("-hwaccel "), "{}", l);
                prop_assert!(!l.contains("tonemap_vaapi") && !l.contains("tonemap_opencl") && !l.contains("tonemap_cuda") && !l.contains("tonemap=1"), "{}", l);
            }
            if hw == Hw::None {
                prop_assert!(!l.contains("hwupload") && !l.contains("init_hw_device") && !l.contains("_vaapi") && !l.contains("_qsv") && !l.contains("_cuda"), "{}", l);
            }
            let encoders = ["libx264", "libx265", "h264_qsv", "hevc_qsv", "h264_vaapi", "hevc_vaapi", "h264_nvenc", "hevc_nvenc"]
                .iter().filter(|e| l.contains(&format!("-c:v {e}"))).count();
            prop_assert_eq!(encoders, 1, "{}", l);
            prop_assert_eq!(l.contains("-low_power 1"), lp && matches!(hw, Hw::Qsv | Hw::Vaapi), "{}", l);
            // Every place the playlist names must be one the muxer can cut at: these two chips need to be told.
            prop_assert_eq!(l.contains("-forced_idr 1"), hw == Hw::Qsv, "{}", l);
            prop_assert_eq!(l.contains("-forced-idr 1"), hw == Hw::Nvenc, "{}", l);
        }
    }
}

/// A segment cut never rounds up past a keyframe: 10.416667 must not become 10.417.
#[test]
fn segment_cuts_are_truncated_to_the_millisecond() {
    let mut j = spec(
        VideoMode::Copy { hevc: false },
        AudioMode::Copy,
        Hw::None,
        "/m/a.mkv",
    );
    j.cuts = vec![10.416667, 20.833, 6.0];
    assert!(
        line(&j).contains("-segment_times 10.416,20.833,6.000 "),
        "{}",
        line(&j)
    );
}

/// Linux takes at most 128 KiB in one argument. The cuts of ten hours in pieces of two seconds were longer.
#[test]
fn the_cuts_of_ten_hours_fit_into_one_argument() {
    let h = VideoMode::H264 {
        max_bitrate: 3_000_000,
        max_height: None,
    };
    let mut j = spec(h, AudioMode::Copy, Hw::None, "/m/a.mkv");
    j.cuts = (1..18_000).map(|i| f64::from(i * 2)).collect();
    let longest = build_argv(&j).iter().map(|a| a.len()).max();
    assert!(longest.is_some_and(|n| n < 120_000), "{longest:?}");
    assert!(line(&j).contains("-segment_times 2,4,6,"));
}

#[test]
fn converted_sound_keeps_to_the_sample_rate_limit() {
    use engine_ffmpeg::argv::{AAC_RATES, aac_rates};
    assert_eq!(aac_rates(None), AAC_RATES);
    assert_eq!(aac_rates(Some(96_000)), AAC_RATES);
    for (limit, first) in [
        (48_000, "48000|44100|"),
        (44_100, "44100|32000|"),
        (40_000, "32000|24000|"),
        (8_000, "8000"),
        (1, "8000"),
    ] {
        let rates = aac_rates(Some(limit));
        let want = format!("aformat=sample_rates={first}");
        assert!(rates.starts_with(&want), "{limit}: {rates}");
    }
}

/// A graphics chip that draws the subtitle over the film itself reads, shrinks, maps and writes the
/// picture without one frame coming back to the CPU.
#[test]
fn a_burned_in_subtitle_stays_on_the_card_that_can_lay_it_over() {
    let enc = VideoMode::H264 {
        max_bitrate: 8_000_000,
        max_height: Some(1080),
    };
    let mut j = spec(enc, AudioMode::Copy, Hw::Qsv, "/m/a.mkv");
    j.hw_decode = true;
    j.hw_overlay = true;
    j.burn_sub = Some(2);
    j.burn_size = Some((3840, 1600));
    j.tone = Some(ToneMap::QsvVpp);
    let l = line(&j);
    assert!(
        l.contains(
            "[0:s:2]scale=2592:1080,format=bgra,hwupload=extra_hw_frames=64[sub];[0:v:0]hwmap,format=qsv,vpp_qsv=w=-1:h=1080"
        ) && l.contains("[t];[t][sub]overlay_qsv=eof_action=pass:repeatlast=0[v]")
            && l.contains("-hwaccel vaapi")
            && l.contains("-map [v]"),
        "{l}"
    );
    assert!(
        !l.contains("tonemapx") && !l.contains("zscale") && !l.contains(" -vf "),
        "{l}"
    );

    // A styled one is drawn on a transparent picture of its own, by the clock of the film.
    j.burn_sub = None;
    j.ass = Some(AssBurn { sub_pos: 1 });
    let l = line(&j);
    assert!(
        l.contains("alphasrc=s=2592x1080:r=10:start=18.000,format=bgra,subtitles=filename=src.mkv:si=1:fontsdir=fonts:alpha=1:sub2video=1,setpts=PTS-18.000/TB,format=bgra,hwupload")
            && l.contains("-hwaccel vaapi")
            && l.contains("-map [v]"),
        "{l}"
    );

    // Not proven, a step down to the CPU, or colours made on the CPU: all of it there, as before.
    for change in [
        (|j: &mut JobSpec| j.hw_overlay = false) as fn(&mut JobSpec),
        |j| j.hw_decode = false,
        |j| j.tone = Some(ToneMap::Tonemapx),
        |j| j.burn_size = None,
    ] {
        let mut k = j.clone();
        change(&mut k);
        let l = line(&k);
        assert!(
            !l.contains("overlay_qsv") && !l.contains("-hwaccel "),
            "{l}"
        );
        assert!(l.contains("-map 0:v:0") && l.contains("subtitles="), "{l}");
    }
}

#[test]
fn a_card_that_deinterlaces_keeps_the_picture() {
    let enc = VideoMode::H264 {
        max_bitrate: 8_000_000,
        max_height: Some(720),
    };
    for (hw, want) in [
        (
            Hw::Qsv,
            "-vf hwmap,format=qsv,deinterlace_qsv=mode=advanced,vpp_qsv=w=-1:h=720",
        ),
        (
            Hw::Vaapi,
            "-vf deinterlace_vaapi=auto=1,scale_vaapi=w=-2:h=720",
        ),
    ] {
        let mut j = spec(enc, AudioMode::Copy, hw, "/m/a.ts");
        j.deinterlace = true;
        j.hw_decode = true;
        j.hw_deinterlace = true;
        let l = line(&j);
        assert!(
            l.contains(want) && l.contains("-hwaccel ") && !l.contains("bwdif"),
            "{l}"
        );
        j.hw_deinterlace = false;
        let l = line(&j);
        assert!(l.contains("bwdif") && !l.contains("-hwaccel "), "{l}");
    }
}

#[test]
fn a_changed_cpu_encode_changes_nothing_on_a_card() {
    let enc = VideoMode::H264 {
        max_bitrate: 8_000_000,
        max_height: None,
    };
    let mut j = spec(enc, AudioMode::Copy, Hw::None, "/m/a.mkv");
    assert!(line(&j).contains("-preset veryfast -crf 23") && !line(&j).contains("-threads:v"));
    j.cpu = engine_ffmpeg::chain::CpuEnc {
        preset: Some("fast"),
        crf: Some(20),
        threads: Some(2),
        fdk_aac: false,
    };
    let l = line(&j);
    assert!(
        l.contains("-preset fast -crf 20") && l.contains("-threads:v 2"),
        "{l}"
    );
    j.hw = Hw::Qsv;
    let l = line(&j);
    assert!(
        l.contains("-preset veryfast") && !l.contains("-threads:v"),
        "{l}"
    );
}

#[test]
fn stereo_is_written_by_the_light_encoder_where_there_is_one() {
    let aac = |channels| AudioMode::Aac {
        channels,
        bitrate: 256_000,
        max_rate: None,
    };
    let mut j = spec(
        VideoMode::Copy { hevc: false },
        aac(2),
        Hw::None,
        "/m/a.mkv",
    );
    assert!(line(&j).contains("-c:a aac "));
    j.cpu.fdk_aac = true;
    let l = line(&j);
    assert!(l.contains("-c:a libfdk_aac "), "{l}");
    j.audio = aac(6);
    assert!(line(&j).contains("-c:a aac "));
}

#[test]
fn sound_leaves_its_run_in_out_at_the_start_of_the_film() {
    let aac = AudioMode::Aac {
        channels: 2,
        bitrate: 256_000,
        max_rate: None,
    };
    let h264 = VideoMode::H264 {
        max_bitrate: 5_000_000,
        max_height: None,
    };
    let mut j = spec(h264, aac, Hw::None, "/m/a.mkv");
    j.start_time = 0.0;
    j.start_segment = 0;
    let l = line(&j);
    assert!(l.contains("-bsf:a noise=drop=lt(pts\\,0)"), "{l}");
    j.start_time = 8.0;
    j.start_segment = 2;
    let l = line(&j);
    assert!(!l.contains("-bsf:a"), "{l}");
    j.start_time = 0.0;
    j.audio = AudioMode::Copy;
    let l = line(&j);
    assert!(!l.contains("-bsf:a"), "{l}");
}
