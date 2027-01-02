//! argv snapshots of the OPT-1 ladder: no request string reaches the vector, every level cuts at
//! the same 2 s, the master playlist lists the levels best first.
use std::path::PathBuf;

use engine_ffmpeg::argv::Hw;
use engine_ffmpeg::ladder::{LadderSpec, Level, level_argv, master_playlist};
use engine_ffmpeg::tonemap::ToneMap;

fn spec(hw: Hw, decode: bool, input: &str) -> LadderSpec {
    LadderSpec {
        input: PathBuf::from(input),
        out_dir: PathBuf::from("/cache/optimized/f1.tmp"),
        levels: vec![Level::P1080, Level::P720],
        src_width: 3840,
        src_height: 2160,
        audio_pos: 1,
        hw,
        hw_device: PathBuf::from("/dev/dri/renderD128"),
        hw_decode: decode,
        tonemap: None,
    }
}

fn line(s: &LadderSpec, l: Level, hw: Hw) -> String {
    level_argv(s, l, hw)
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

const HEAD: &str = "-nostdin -hide_banner -nostats -loglevel error -protocol_whitelist file,pipe -format_whitelist matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,mpegts,mpeg,ogg,flac,mp3,wav,aac,ac3,eac3,dts,asf,flv,h264,hevc";
const TAIL: &str = "-force_key_frames expr:gte(t,n_forced*2) -c:a aac -ac 2 -b:a 128000 -f hls -hls_time 2 -hls_playlist_type vod -hls_segment_type fmp4 -hls_segment_options use_editlist=0 -hls_flags independent_segments -hls_fmp4_init_filename init.mp4 -hls_segment_filename /cache/optimized/f1.tmp/720p/%05d.m4s /cache/optimized/f1.tmp/720p/index.m3u8";

#[test]
fn software_snapshot() {
    let l = line(&spec(Hw::None, false, "/m/a.mkv"), Level::P720, Hw::None);
    assert_eq!(
        l,
        format!(
            "{HEAD} -i file:/m/a.mkv -map 0:v:0 -map 0:a:1? -sn -dn -map_metadata -1 -map_chapters -1 -vf scale=-2:720,format=yuv420p -c:v libx264 -preset veryfast -profile:v high -sc_threshold 0 -fps_mode:v vfr -enc_time_base:v 1:90000 -b:v 2000000 -maxrate 2000000 -bufsize 4000000 {TAIL}"
        )
    );
}

#[test]
fn qsv_and_vaapi_snapshots() {
    let q = line(&spec(Hw::Qsv, true, "/m/a.mkv"), Level::P720, Hw::Qsv);
    assert!(q.contains("-hwaccel qsv"), "{q}");
    assert!(
        q.contains("-vf vpp_qsv=w=-1:h=720:format=nv12 -c:v h264_qsv -preset medium -forced_idr 1")
    );
    assert!(q.ends_with(TAIL));
    let v = line(&spec(Hw::Vaapi, false, "/m/a.mkv"), Level::P720, Hw::Vaapi);
    assert!(!v.contains("-hwaccel"), "{v}");
    assert!(v.contains("-vf scale=-2:720,format=nv12,hwupload -c:v h264_vaapi -b:v 2000000"));
}

#[test]
fn a_hostile_name_is_only_a_file_name() {
    for name in ["-f", "concat:a|b", "http://x/y", "/m/evil -i.mkv"] {
        let a = level_argv(&spec(Hw::None, false, name), Level::P720, Hw::None);
        let at: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        let i = at.iter().position(|x| x == "-i").expect("-i");
        assert!(at[i + 1].starts_with("file:"), "{at:?}");
        assert_eq!(at.iter().filter(|x| x.as_str() == "-i").count(), 1);
    }
}

#[test]
fn master_lists_best_first_with_even_widths() {
    let m = master_playlist(&spec(Hw::None, false, "/m/a.mkv"));
    let want = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=8928000,AVERAGE-BANDWIDTH=8128000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\"\n1080p/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2328000,AVERAGE-BANDWIDTH=2128000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\"\n720p/index.m3u8\n";
    assert_eq!(m, want);
}

fn hdr(hw: Hw, decode: bool, tone: ToneMap) -> LadderSpec {
    LadderSpec {
        tonemap: Some(tone),
        ..spec(hw, decode, "/m/hdr.mkv")
    }
}

#[test]
fn hdr_source_with_a_proven_qsv_method_maps_on_the_gpu() {
    let l = line(&hdr(Hw::Qsv, true, ToneMap::QsvVpp), Level::P720, Hw::Qsv);
    assert!(l.contains("-hwaccel qsv"), "{l}");
    assert!(
        l.contains("-vf vpp_qsv=w=-1:h=720:format=p010,vpp_qsv=format=nv12:tonemap=1:out_color_matrix=bt709"),
        "{l}"
    );
    // Software decode: scale on the CPU, upload 10-bit, map on the GPU.
    let l = line(&hdr(Hw::Qsv, false, ToneMap::QsvVpp), Level::P720, Hw::Qsv);
    assert!(
        l.contains(
            "-vf scale=-2:720,format=p010,hwupload=extra_hw_frames=64,vpp_qsv=format=nv12:tonemap=1"
        ),
        "{l}"
    );
    assert!(!l.contains("-hwaccel"), "{l}");
}

#[test]
fn hdr_source_without_a_gpu_method_uses_the_cpu_filter() {
    let l = line(
        &hdr(Hw::None, false, ToneMap::Zscale),
        Level::P720,
        Hw::None,
    );
    assert!(
        l.contains(
            "-vf scale=-2:720,zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable"
        ),
        "{l}"
    );
    assert!(l.contains("format=yuv420p -c:v libx264"), "{l}");
    let l = line(
        &hdr(Hw::Vaapi, true, ToneMap::Tonemapx),
        Level::P720,
        Hw::Vaapi,
    );
    assert!(
        !l.contains("-hwaccel"),
        "CPU filter needs frames in system memory: {l}"
    );
    assert!(l.contains("scale=-2:720,tonemapx=tonemap=bt2390"), "{l}");
    assert!(l.contains("format=nv12,hwupload -c:v h264_vaapi"), "{l}");
}

#[test]
fn a_failed_gpu_level_falls_back_to_the_cpu_filter() {
    // The software retry of a GPU level never sees a GPU filter.
    let l = line(&hdr(Hw::Qsv, true, ToneMap::QsvVpp), Level::P720, Hw::None);
    assert!(!l.contains("vpp_qsv") && l.contains("zscale"), "{l}");
}
