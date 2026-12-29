#![allow(clippy::unwrap_used, clippy::expect_used)]
//! MED-xx cases of the lessons file on handwritten ffprobe JSON.

use engine_domain::{ProbeError, StreamKind};
use engine_media::{parse_chapters, parse_ffprobe_json};

fn load(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn mkv_movie_streams_and_flags() {
    let info = parse_ffprobe_json(&load("mkv_movie.json")).unwrap();
    assert_eq!(info.container, "mkv"); // MED-03
    assert_eq!(info.duration_ms, Some(7_200_123));
    assert_eq!(info.bitrate, Some(8_000_000));
    assert_eq!(info.streams.len(), 5);
    let v = &info.streams[0];
    assert_eq!(v.kind, Some(StreamKind::Video));
    assert_eq!((v.width, v.height), (Some(1920), Some(1080)));
    assert_eq!(v.bit_depth, Some(8)); // MED-06
    assert_eq!(v.frame_rate, Some(23.976));
    assert_eq!(v.bit_rate, Some(8_000_000 - 640_000 - 192_000)); // MED-01
    assert_eq!(v.video_range.as_deref(), Some("SDR"));
    assert!(v.is_default);
    let a = &info.streams[1];
    assert_eq!(a.language.as_deref(), Some("deu")); // MED-15
    assert_eq!(a.channels, Some(6));
    assert_eq!(a.title.as_deref(), Some("Deutsch 5.1"));
    let a2 = &info.streams[2];
    assert_eq!(a2.language.as_deref(), Some("zho"));
    assert_eq!(a2.title, None); // MED-09
    let forced = &info.streams[3];
    assert!(forced.is_forced);
    assert_eq!(forced.language.as_deref(), Some("zh")); // zh-Hans
    assert!(info.streams[4].is_hi); // MED-08
}

#[test]
fn chapters_round_to_ms() {
    let ch = parse_chapters(&load("mkv_movie.json"));
    assert_eq!(ch.len(), 2);
    assert_eq!(ch[0].end_ms, 300_042); // MED-20
    assert_eq!(ch[0].title.as_deref(), Some("Intro"));
    assert_eq!(ch[1].start_ms, 300_042);
}

#[test]
fn dolby_vision_and_hdr() {
    let info = parse_ffprobe_json(&load("dv_hevc.json")).unwrap();
    let v = &info.streams[0];
    assert_eq!(v.bit_depth, Some(10));
    assert_eq!(v.dv_profile, Some(8)); // MED-10
    assert_eq!(v.dv_level, Some(6));
    assert_eq!(v.dv_bl_compat_id, Some(1));
    assert_eq!(v.dv_el_present, Some(false));
    assert_eq!(v.video_range.as_deref(), Some("DolbyVision"));
    assert_eq!(v.color_transfer.as_deref(), Some("smpte2084"));
}

#[test]
fn flac_takes_format_bitrate_and_depth() {
    let info = parse_ffprobe_json(&load("flac_music.json")).unwrap();
    assert_eq!(info.container, "flac");
    assert_eq!(info.streams[0].bit_rate, Some(900_000)); // MED-02
    assert_eq!(info.streams[0].bit_depth, Some(16));
    assert_eq!(info.duration_ms, Some(215_400));
}

#[test]
fn cover_art_is_an_attachment_not_video() {
    let info = parse_ffprobe_json(&load("mp3_cover.json")).unwrap();
    assert_eq!(info.streams[1].kind, Some(StreamKind::Attachment)); // MED-07
    assert!(
        info.streams
            .iter()
            .all(|s| s.kind != Some(StreamKind::Video))
    );
}

#[test]
fn webm_container_and_tag_duration() {
    let info = parse_ffprobe_json(&load("webm_tagdur.json")).unwrap();
    assert_eq!(info.container, "webm"); // MED-03
    assert_eq!(info.duration_ms, Some(2_530_123)); // MED-13
    assert_eq!(info.streams[1].language.as_deref(), Some("und"));
}

#[test]
fn garbage_is_corrupt_never_a_panic() {
    for bad in [
        &b""[..],
        b"null",
        b"[]",
        b"{}",
        b"{\"streams\":[]}",
        b"{\"streams\":[1,2,\"x\",null]}",
        b"\xff\xfe\x00",
        b"{\"streams\":[{\"width\":-5,\"height\":1e400,\"codec_type\":\"video\"}],\"format\":{\"duration\":\"1e999\"}}",
    ] {
        let _ = parse_ffprobe_json(bad);
        let _ = parse_chapters(bad);
    }
    assert_eq!(parse_ffprobe_json(b"{}"), Err(ProbeError::Corrupt));
    assert!(parse_ffprobe_json(b"{\"streams\":[1,2]}").is_ok());
}

#[test]
fn hostile_strings_are_capped() {
    let long = "x".repeat(100_000);
    let json = format!(
        "{{\"streams\":[{{\"codec_type\":\"audio\",\"tags\":{{\"title\":\"{long}\",\"language\":\"{long}\"}}}}],\"format\":{{}}}}"
    );
    let info = parse_ffprobe_json(json.as_bytes()).unwrap();
    assert!(info.streams[0].title.as_deref().unwrap().len() <= 512);
    assert!(info.streams[0].language.as_deref().unwrap().len() <= 512);
}

#[test]
fn music_tags_are_read_case_insensitively() {
    let json = br#"{"streams":[{"index":0,"codec_name":"flac","codec_type":"audio"}],
    "format":{"format_name":"flac","tags":{"TITLE":"Song","ARTIST":"A","ALBUMARTIST":"Band","ALBUM":"Rec","DISCNUMBER":"2/3","track":"05/12","DATE":"2004-06-01","GENRE":"Rock; Pop"}}}"#;
    let t = parse_ffprobe_json(json).unwrap().tags.unwrap();
    assert_eq!(t.album_artist.as_deref(), Some("Band"));
    assert_eq!((t.disc, t.track, t.year), (Some(2), Some(5), Some(2004)));
    assert_eq!(t.genres, vec!["Rock", "Pop"]);
    // Video files carry no music tags.
    let v = br#"{"streams":[{"index":0,"codec_name":"h264","codec_type":"video"}],"format":{"tags":{"title":"Movie"}}}"#;
    assert!(parse_ffprobe_json(v).unwrap().tags.is_none());
}

fn video(extra: &str) -> engine_domain::StreamRow {
    let j = format!(
        r#"{{"streams":[{{"index":0,"codec_type":"video","codec_name":"mpeg2video","width":720,"height":576{extra}}}],"format":{{"format_name":"mpeg"}}}}"#
    );
    parse_ffprobe_json(j.as_bytes()).unwrap().streams.remove(0)
}

#[test]
fn interlaced_order_and_anamorphic_sar_are_kept() {
    let v = video(r#","field_order":"tt","sample_aspect_ratio":"16:15""#);
    assert_eq!(v.field_order.as_deref(), Some("tt"));
    assert!(v.is_interlaced());
    assert_eq!(v.sar.as_deref(), Some("16:15"));
    assert_eq!(v.display_aspect().as_deref(), Some("4:3"));
    let p = video(r#","field_order":"progressive","sample_aspect_ratio":"1:1""#);
    assert!(!p.is_interlaced() && p.sar.is_none());
    assert_eq!(p.display_aspect().as_deref(), Some("5:4"));
    let u = video(r#","field_order":"unknown","sample_aspect_ratio":"0:1""#);
    assert!(u.field_order.is_none() && u.sar.is_none() && !u.is_interlaced());
}

#[test]
fn rotation_is_clockwise_quarter_turns_from_matrix_or_tag() {
    let m = |r: &str| {
        video(&format!(
            r#","side_data_list":[{{"side_data_type":"Display Matrix","rotation":{r}}}]"#
        ))
        .rotation
    };
    // ffprobe prints counter-clockwise: -90 is a clockwise quarter turn.
    assert_eq!(m("-90"), Some(90));
    assert_eq!(m("90"), Some(270));
    assert_eq!(m("180"), Some(180));
    assert_eq!(m("0"), None);
    assert_eq!(m("37"), None);
    assert_eq!(video(r#","tags":{"rotate":"90"}"#).rotation, Some(90));
    assert_eq!(video("").rotation, None);
}

#[test]
fn mojibake_tags_are_repaired_and_latin_text_stays() {
    // ffprobe output for an ID3v2.3 file whose "Latin-1" frames hold CP1251 bytes.
    let latin1 = |s: &str| -> String {
        let (b, _, _) = encoding_rs::WINDOWS_1251.encode(s);
        b.iter().map(|&c| char::from(c)).collect()
    };
    let json = serde_json::json!({
        "streams": [{"index": 0, "codec_name": "mp3", "codec_type": "audio"}],
        "format": {"format_name": "mp3", "tags": {
            "title": latin1("Группа крови"),
            "artist": latin1("Кино"),
            "album": latin1("Группа крови"),
        }},
    })
    .to_string();
    let t = parse_ffprobe_json(json.as_bytes()).unwrap().tags.unwrap();
    assert_eq!(t.artist.as_deref(), Some("Кино"));
    assert_eq!(t.title.as_deref(), Some("Группа крови"));

    let ok = serde_json::json!({
        "streams": [{"index": 0, "codec_name": "mp3", "codec_type": "audio"}],
        "format": {"format_name": "mp3", "tags": {
            "title": "Dr. Feelgood", "artist": "Mötley Crüe", "album": "Dr. Feelgood"}},
    })
    .to_string();
    let t = parse_ffprobe_json(ok.as_bytes()).unwrap().tags.unwrap();
    assert_eq!(t.artist.as_deref(), Some("Mötley Crüe"));
}
