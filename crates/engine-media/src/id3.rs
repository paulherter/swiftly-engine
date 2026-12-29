//! Synced lyrics (ID3v2 `SYLT`) as LRC text. ffprobe shows `USLT` but not `SYLT`, so the head of
//! an mp3 is read here. Pure over bytes, never panics, every size capped.

use crate::parse::{MAX_LYRICS, lyrics_text};

/// How much of the file start is read for the tag (the tag size is capped too).
pub const MAX_ID3_BYTES: usize = 4 * 1024 * 1024;

/// The first `SYLT` frame of an ID3v2.3/2.4 tag at the start of `data` as LRC lines
/// (`[mm:ss.xx]text`), when the time stamps are in milliseconds and the content type is lyrics
/// (1) or the frame has none. Compressed, encrypted or unsynchronised-frame data gives `None`.
pub fn sylt_lrc(data: &[u8]) -> Option<String> {
    if data.len() < 10 || &data[..3] != b"ID3" {
        return None;
    }
    let ver = data[3];
    if ver != 3 && ver != 4 {
        return None;
    }
    let flags = data[5];
    // Whole-tag unsynchronisation (2.3) would need un-escaping: skip such tags.
    if flags & 0x80 != 0 && ver == 3 {
        return None;
    }
    let size = synchsafe(&data[6..10])?;
    let end = (10 + size).min(data.len()).min(MAX_ID3_BYTES);
    let mut pos = 10;
    if flags & 0x40 != 0 {
        // Extended header: its size sits first (synchsafe in 2.4, plain in 2.3).
        let ext = if ver == 4 {
            synchsafe(data.get(pos..pos + 4)?)?
        } else {
            be32(data.get(pos..pos + 4)?) + 4
        };
        pos += ext;
    }
    while pos + 10 <= end {
        let id = &data[pos..pos + 4];
        if id[0] == 0 {
            break; // padding
        }
        let fsize = if ver == 4 {
            synchsafe(&data[pos + 4..pos + 8])?
        } else {
            be32(&data[pos + 4..pos + 8])
        };
        let fflags = data[pos + 8..pos + 10].to_vec();
        let body_start = pos + 10;
        let body_end = body_start.checked_add(fsize)?;
        if body_end > end {
            return None;
        }
        if id == b"SYLT" {
            // Flags: v2.3 compression 0x0080, encryption 0x0040, grouping 0x0020;
            // v2.4 grouping 0x0040, compression 0x0008, encryption 0x0004, unsync 0x0002,
            // data length 0x0001.
            let bad = if ver == 4 {
                fflags[1] & 0x0e != 0
            } else {
                fflags[1] & 0xc0 != 0
            };
            if bad {
                return None;
            }
            let mut body = &data[body_start..body_end];
            if ver == 4 && fflags[1] & 0x01 != 0 {
                body = body.get(4..)?;
            }
            if ver == 4 && fflags[1] & 0x40 != 0 {
                body = body.get(1..)?;
            }
            if ver == 3 && fflags[1] & 0x20 != 0 {
                body = body.get(1..)?;
            }
            return parse_sylt(body);
        }
        pos = body_end;
    }
    None
}

fn parse_sylt(b: &[u8]) -> Option<String> {
    // encoding(1) language(3) time-format(1) content-type(1) descriptor(terminated) entries
    if b.len() < 6 {
        return None;
    }
    let enc = b[0];
    let (time_format, content) = (b[4], b[5]);
    if time_format != 2 || !(content == 1 || content == 0) {
        return None; // MPEG frames as time, or not lyrics (chords, text transcription ...)
    }
    let mut rest = skip_terminated(&b[6..], enc)?;
    let mut lines: Vec<(u32, String)> = Vec::new();
    while !rest.is_empty() && lines.len() < 20_000 {
        let (txt, after) = take_terminated(rest, enc)?;
        let ts = after.get(..4)?;
        let t = u32::from_be_bytes([ts[0], ts[1], ts[2], ts[3]]);
        rest = &after[4..];
        let s = decode(txt, enc);
        lines.push((t, s));
    }
    if lines.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (ms, s) in lines {
        // A text may carry its own line break before the next stamp.
        let s = s.replace(['\n', '\r'], " ");
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "[{:02}:{:02}.{:02}]{}\n",
            ms / 60_000,
            ms / 1000 % 60,
            ms % 1000 / 10,
            s
        ));
        if out.len() > MAX_LYRICS {
            break;
        }
    }
    let out = lyrics_text(&out);
    (!out.is_empty()).then_some(out)
}

/// Text up to its terminator (one zero byte, two for UTF-16), and what follows it.
fn take_terminated(b: &[u8], enc: u8) -> Option<(&[u8], &[u8])> {
    if enc == 1 || enc == 2 {
        let mut i = 0;
        while i + 1 < b.len() {
            if b[i] == 0 && b[i + 1] == 0 {
                return Some((&b[..i], &b[i + 2..]));
            }
            i += 2;
        }
        None
    } else {
        let i = b.iter().position(|c| *c == 0)?;
        Some((&b[..i], &b[i + 1..]))
    }
}

fn skip_terminated(b: &[u8], enc: u8) -> Option<&[u8]> {
    take_terminated(b, enc).map(|(_, r)| r)
}

fn decode(b: &[u8], enc: u8) -> String {
    match enc {
        1 => utf16(b, true),
        2 => utf16(b, false),
        3 => String::from_utf8_lossy(b).into_owned(),
        _ => b.iter().map(|c| char::from(*c)).collect(), // ISO-8859-1
    }
}

/// UTF-16 with a byte order mark when `bom`, else big endian.
fn utf16(b: &[u8], bom: bool) -> String {
    let (mut le, mut b) = (false, b);
    if bom && b.len() >= 2 {
        if b[0] == 0xFF && b[1] == 0xFE {
            le = true;
            b = &b[2..];
        } else if b[0] == 0xFE && b[1] == 0xFF {
            b = &b[2..];
        }
    }
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            if le {
                u16::from_le_bytes(*c)
            } else {
                u16::from_be_bytes(*c)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn synchsafe(b: &[u8]) -> Option<usize> {
    let b = b.get(..4)?;
    if b.iter().any(|x| x & 0x80 != 0) {
        return None;
    }
    Some(b.iter().fold(0usize, |a, x| (a << 7) | usize::from(*x)))
}

fn be32(b: &[u8]) -> usize {
    usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(usize::MAX / 2)
}
