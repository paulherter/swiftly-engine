#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Embedded lyrics: the tag names ffprobe shows for ID3 USLT, Vorbis/FLAC and MP4, and ID3 SYLT.

use engine_media::id3::sylt_lrc;
use engine_media::parse_ffprobe_json;

fn json(tags: &str) -> Vec<u8> {
    format!(
        r#"{{"streams":[{{"codec_type":"audio","codec_name":"mp3"}}],
            "format":{{"format_name":"mp3","duration":"1.0","tags":{{"title":"T","artist":"Guest",{tags}}}}}}}"#
    )
    .into_bytes()
}

fn lyrics_of(tags: &str) -> Option<String> {
    parse_ffprobe_json(&json(tags))
        .unwrap()
        .tags
        .and_then(|t| t.lyrics)
}

#[test]
fn id3_vorbis_and_mp4_tag_names_all_count() {
    assert_eq!(
        lyrics_of(r#""lyrics-eng":"la\r\nla""#).as_deref(),
        Some("la\nla")
    );
    assert_eq!(lyrics_of(r#""LYRICS":"one""#).as_deref(), Some("one"));
    assert_eq!(
        lyrics_of(r#""UNSYNCEDLYRICS":"two""#).as_deref(),
        Some("two")
    );
    assert_eq!(lyrics_of(r#""lyrics":"three""#).as_deref(), Some("three"));
    assert_eq!(lyrics_of(r#""comment":"x""#), None);
    assert_eq!(lyrics_of(r#""lyrics":"  ""#), None);
}

#[test]
fn a_time_stamped_text_wins_over_a_plain_one_and_the_track_artist_is_kept() {
    let t = parse_ffprobe_json(&json(
        r#""UNSYNCEDLYRICS":"plain","LYRICS":"[00:01.00]Hi\n[00:02.50]There""#,
    ))
    .unwrap()
    .tags
    .unwrap();
    assert_eq!(t.lyrics.as_deref(), Some("[00:01.00]Hi\n[00:02.50]There"));
    assert_eq!(t.artist.as_deref(), Some("Guest"));
}

fn frame(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut f = id.to_vec();
    f.extend((body.len() as u32).to_be_bytes());
    f.extend([0, 0]);
    f.extend(body);
    f
}

fn tag(frames: &[u8]) -> Vec<u8> {
    let n = frames.len();
    let mut t = b"ID3\x03\x00\x00".to_vec();
    t.extend([
        ((n >> 21) & 0x7f) as u8,
        ((n >> 14) & 0x7f) as u8,
        ((n >> 7) & 0x7f) as u8,
        (n & 0x7f) as u8,
    ]);
    t.extend(frames);
    t
}

#[test]
fn sylt_becomes_lrc_lines() {
    // UTF-8 (3 is v2.4 only; v2.3 uses ISO-8859-1 = 0 or UTF-16 = 1): use ISO-8859-1.
    let mut body = vec![0u8];
    body.extend(b"eng");
    body.extend([2, 1]); // milliseconds, lyrics
    body.push(0); // empty descriptor
    for (text, ms) in [("Hello", 1500u32), ("World", 65_250)] {
        body.extend(text.as_bytes());
        body.push(0);
        body.extend(ms.to_be_bytes());
    }
    let data = tag(&frame(b"SYLT", &body));
    assert_eq!(
        sylt_lrc(&data).as_deref(),
        Some("[00:01.50]Hello\n[01:05.25]World")
    );
}

#[test]
fn sylt_in_utf16_and_garbage_never_panic() {
    let mut body = vec![1u8];
    body.extend(b"eng");
    body.extend([2, 1]);
    body.extend([0xFF, 0xFE, 0, 0]); // BOM descriptor, empty, terminator
    let hi: Vec<u8> = "Hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
    body.extend([0xFF, 0xFE]);
    body.extend(hi);
    body.extend([0, 0]);
    body.extend(2000u32.to_be_bytes());
    let data = tag(&frame(b"SYLT", &body));
    assert_eq!(sylt_lrc(&data).as_deref(), Some("[00:02.00]Hi"));
    // MPEG-frame time stamps, a cut tag and random bytes give nothing, and no panic.
    let mut frames = body.clone();
    frames[4] = 1;
    assert_eq!(sylt_lrc(&tag(&frame(b"SYLT", &frames))), None);
    assert_eq!(sylt_lrc(&data[..data.len() - 5]), None);
    for n in 0..64u8 {
        let junk: Vec<u8> = (0..200u32).map(|i| (i as u8).wrapping_mul(n)).collect();
        let _ = sylt_lrc(&junk);
        let mut t = b"ID3\x03\x00\x00\x00\x00\x01\x00".to_vec();
        t.extend(junk);
        let _ = sylt_lrc(&t);
    }
}
