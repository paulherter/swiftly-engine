#![allow(clippy::unwrap_used, clippy::expect_used)]
//! ReplayGain tags: ID3/Vorbis `REPLAYGAIN_*`, Opus `R128_*`, and files without any.

use engine_domain::Gain;
use engine_media::parse_ffprobe_json;

fn gain_of(tags: &str) -> Option<Gain> {
    let json = format!(
        r#"{{"streams":[{{"codec_type":"audio","codec_name":"flac"}}],
            "format":{{"format_name":"flac","duration":"1.0","tags":{{"title":"T",{tags}}}}}}}"#
    );
    parse_ffprobe_json(json.as_bytes())
        .unwrap()
        .tags
        .and_then(|t| t.gain)
}

#[test]
fn replaygain_tags_are_read_with_or_without_the_db_unit() {
    let g = gain_of(
        r#""REPLAYGAIN_TRACK_GAIN":"-6.52 dB","REPLAYGAIN_ALBUM_GAIN":"+3.10 dB","REPLAYGAIN_TRACK_PEAK":"0.988","replaygain_album_peak":"1.02""#,
    )
    .unwrap();
    assert_eq!(g.track_db, Some(-6.52));
    assert_eq!(g.album_db, Some(3.10));
    assert_eq!(g.track_peak, Some(0.988));
    assert_eq!(g.album_peak, Some(1.02));
    let g = gain_of(r#""replaygain_track_gain":"-2""#).unwrap();
    assert_eq!(g.track_db, Some(-2.0));
    assert_eq!(g.album_db, None);
}

#[test]
fn opus_r128_gain_is_q7_8_and_moves_to_the_minus_18_reference() {
    // -256 = -1 dB below -23 LUFS: +5 dB moves it to the -18 LUFS reference.
    let g = gain_of(r#""R128_TRACK_GAIN":"-256","R128_ALBUM_GAIN":"512""#).unwrap();
    assert_eq!(g.track_db, Some(4.0));
    assert_eq!(g.album_db, Some(7.0));
    // A real ReplayGain tag wins over R128.
    let g = gain_of(r#""REPLAYGAIN_TRACK_GAIN":"-1.0 dB","R128_TRACK_GAIN":"-256""#).unwrap();
    assert_eq!(g.track_db, Some(-1.0));
}

#[test]
fn files_without_gain_or_with_garbage_have_none() {
    assert_eq!(gain_of(r#""artist":"x""#), None);
    assert_eq!(gain_of(r#""REPLAYGAIN_TRACK_GAIN":"loud""#), None);
    assert_eq!(gain_of(r#""REPLAYGAIN_TRACK_GAIN":"999 dB""#), None);
    assert_eq!(gain_of(r#""R128_TRACK_GAIN":"abc""#), None);
}

#[test]
fn picard_track_id_is_the_recording_and_the_release_track_id_is_its_own() {
    let json = r#"{"streams":[{"codec_type":"audio","codec_name":"flac"}],
        "format":{"format_name":"flac","duration":"1.0","tags":{"title":"T",
        "MUSICBRAINZ_TRACKID":"0e0e0e0e-d987-4042-ae91-78d6a3267d69",
        "MUSICBRAINZ_RELEASETRACKID":"b1a9c0e9-d987-4042-ae91-78d6a3267d69"}}}"#;
    let t = parse_ffprobe_json(json.as_bytes()).unwrap().tags.unwrap();
    assert_eq!(
        t.mb_recording_id.as_deref(),
        Some("0e0e0e0e-d987-4042-ae91-78d6a3267d69")
    );
    assert_eq!(
        t.mb_track_id.as_deref(),
        Some("b1a9c0e9-d987-4042-ae91-78d6a3267d69")
    );
}
