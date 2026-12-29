//! What a channel sends, read from the first bytes: the programme tables (PAT, PMT) of an MPEG
//! transport stream, or the sample entries of an fMP4 init segment. No second connection and no
//! ffprobe: the reader looks at the bytes that are on their way to the player anyway.

use std::collections::HashMap;

const PACKET: usize = 188;
const SYNC: u8 = 0x47;
/// A section longer than this is broken.
const MAX_SECTION: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub pid: u16,
    /// ffmpeg's name (`h264`, `ac3` ...), as Jellyfin writes it too.
    pub codec: &'static str,
    /// Three letters, as sent.
    pub language: Option<String>,
    /// Commentary for the visually impaired, or a clean track for the hard of hearing.
    pub special: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Codecs {
    pub video: Option<Track>,
    pub audio: Vec<Track>,
}

impl Codecs {
    /// The sound everybody expects: the first track that is no special service.
    pub fn main_audio(&self) -> Option<&Track> {
        self.audio
            .iter()
            .find(|t| !t.special)
            .or(self.audio.first())
    }
}

/// Reads PAT and PMT out of a transport stream, whatever the chunk sizes.
#[derive(Default)]
pub struct TsReader {
    rest: Vec<u8>,
    /// The last packet ended where the next one began.
    in_step: bool,
    pmt_pid: Option<u16>,
    sections: HashMap<u16, Vec<u8>>,
    codecs: Option<Codecs>,
}

impl TsReader {
    /// Takes the next bytes. `true` when the programme's codecs became known or changed.
    pub fn feed(&mut self, data: &[u8]) -> bool {
        let before = self.codecs.clone();
        self.rest.extend_from_slice(data);
        let mut at = 0;
        while self.rest.len() - at >= PACKET {
            // In step when this packet and the next one start with the sync byte, which may also be
            // any byte inside a packet.
            let next = self.rest.get(at + PACKET);
            if self.rest[at] != SYNC || next.is_some_and(|b| *b != SYNC) {
                at += 1;
                self.in_step = false;
                continue;
            }
            if next.is_none() && !self.in_step {
                break;
            }
            self.in_step = true;
            let packet: [u8; PACKET] = match self.rest[at..at + PACKET].try_into() {
                Ok(p) => p,
                Err(_) => break,
            };
            self.packet(&packet);
            at += PACKET;
        }
        self.rest.drain(..at);
        self.codecs != before
    }

    pub fn codecs(&self) -> Option<&Codecs> {
        self.codecs.as_ref()
    }

    fn packet(&mut self, p: &[u8; PACKET]) {
        let pid = u16::from(p[1] & 0x1f) << 8 | u16::from(p[2]);
        if pid != 0 && Some(pid) != self.pmt_pid {
            return;
        }
        let start = p[1] & 0x40 != 0;
        let mut at = 4;
        if p[3] & 0x20 != 0 {
            at += 1 + usize::from(p[4]);
        }
        if p[3] & 0x10 == 0 || at >= PACKET {
            return;
        }
        let mut body = &p[at..];
        if start {
            let pointer = usize::from(body[0]);
            let Some(b) = body.get(1 + pointer..) else {
                return;
            };
            body = b;
            self.sections.insert(pid, Vec::new());
        }
        let Some(buf) = self.sections.get_mut(&pid) else {
            return;
        };
        buf.extend_from_slice(body);
        if buf.len() < 3 {
            return;
        }
        let len = 3 + (usize::from(buf[1] & 0x0f) << 8 | usize::from(buf[2]));
        if len > MAX_SECTION {
            self.sections.remove(&pid);
        } else if buf.len() >= len {
            let mut section = self.sections.remove(&pid).unwrap_or_default();
            section.truncate(len);
            if crc_ok(&section) {
                self.section(pid, &section);
            }
        }
    }

    fn section(&mut self, pid: u16, s: &[u8]) {
        // Table id, length, id, version (bit 0: valid now), section numbers; a CRC at the end.
        if s.len() < 12 || s[5] & 1 == 0 {
            return;
        }
        let body = &s[8..s.len() - 4];
        if pid == 0 && s[0] == 0 {
            // The first programme; number 0 names the network table.
            self.pmt_pid = body
                .as_chunks::<4>()
                .0
                .iter()
                .find(|e| e[0] != 0 || e[1] != 0)
                .map(|e| u16::from(e[2] & 0x1f) << 8 | u16::from(e[3]));
        } else if s[0] == 2 {
            self.codecs = programme(body);
        }
    }
}

fn programme(body: &[u8]) -> Option<Codecs> {
    let len12 = |b: &[u8], i: usize| -> Option<usize> {
        Some(usize::from(b.get(i)? & 0x0f) << 8 | usize::from(*b.get(i + 1)?))
    };
    let mut rest = body.get(4 + len12(body, 2)?..)?;
    let mut out = Codecs::default();
    while rest.len() >= 5 {
        let pid = u16::from(rest[1] & 0x1f) << 8 | u16::from(rest[2]);
        let info = 5 + len12(rest, 3)?;
        let descriptors = rest.get(5..info)?;
        if let Some((codec, picture)) = codec_of(rest[0], descriptors) {
            let (language, special) = service(descriptors);
            let t = Track {
                pid,
                codec,
                language,
                special,
            };
            if !picture {
                out.audio.push(t);
            } else if out.video.is_none() {
                out.video = Some(t);
            }
        }
        rest = &rest[info..];
    }
    Some(out)
}

/// Descriptors as `(tag, content)`.
fn each(mut d: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let (tag, len) = (*d.first()?, usize::from(*d.get(1)?));
        let content = d.get(2..2 + len)?;
        d = &d[2 + len..];
        Some((tag, content))
    })
}

/// `(codec, is it a picture)`, `None` for everything that is neither picture nor sound.
fn codec_of(stream_type: u8, descriptors: &[u8]) -> Option<(&'static str, bool)> {
    Some(match stream_type {
        0x01 => ("mpeg1video", true),
        0x02 => ("mpeg2video", true),
        0x10 => ("mpeg4", true),
        0x1b => ("h264", true),
        0x24 => ("hevc", true),
        0x33 => ("vvc", true),
        0xea => ("vc1", true),
        0x03 | 0x04 => ("mp2", false),
        0x0f => ("aac", false),
        0x11 => ("aac_latm", false),
        0x81 => ("ac3", false),
        0x82 | 0x85 | 0x86 | 0x8a => ("dts", false),
        0x83 => ("truehd", false),
        0x84 | 0x87 => ("eac3", false),
        // Private data: DVB says in a descriptor what it is.
        0x06 => each(descriptors).find_map(|(tag, c)| {
            Some((
                match (tag, c) {
                    (0x6a, _) | (0x05, b"AC-3") => "ac3",
                    (0x7a, _) | (0x05, b"EAC3") => "eac3",
                    (0x7b, _) => "dts",
                    (0x7c, _) => "aac_latm",
                    (0x05, b"Opus") => "opus",
                    (0x05, b"HEVC") => return Some(("hevc", true)),
                    // The extension descriptor for AC-4.
                    (0x7f, [0x15, ..]) => "ac4",
                    _ => return None,
                },
                false,
            ))
        })?,
        _ => return None,
    })
}

/// Language and whether the track is a special service (ISO 639 descriptor, supplementary audio).
fn service(descriptors: &[u8]) -> (Option<String>, bool) {
    let (mut language, mut special) = (None, false);
    for (tag, c) in each(descriptors) {
        match (tag, c) {
            (0x0a, [a, b, d, kind, ..]) => {
                let l = String::from_utf8_lossy(&[*a, *b, *d]).to_lowercase();
                special |= matches!(kind, 2 | 3);
                // German stations mark the described track only by the made-up languages `qad` and `nar`.
                special |= matches!(l.as_str(), "qad" | "nar");
                if l.bytes().all(|b| b.is_ascii_lowercase()) {
                    language = Some(l);
                }
            }
            // Supplementary audio: mix type and editorial classification (0 = main audio).
            (0x7f, [0x06, flags, ..]) => special |= (flags >> 2) & 0x1f != 0,
            _ => {}
        }
    }
    (language, special)
}

fn crc_ok(section: &[u8]) -> bool {
    let mut crc = u32::MAX;
    for b in section {
        crc ^= u32::from(*b) << 24;
        for _ in 0..8 {
            crc = crc << 1 ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 };
        }
    }
    crc == 0
}

/// The codecs of an fMP4 init segment, by its sample entries. Track ids are not needed (`pid` 0).
pub fn fmp4_codecs(init: &[u8]) -> Option<Codecs> {
    const ENTRIES: [(&[u8], &str, bool); 9] = [
        (b"avc1", "h264", true),
        (b"avc3", "h264", true),
        (b"hvc1", "hevc", true),
        (b"hev1", "hevc", true),
        (b"av01", "av1", true),
        (b"mp4a", "aac", false),
        (b"ac-3", "ac3", false),
        (b"ec-3", "eac3", false),
        (b"Opus", "opus", false),
    ];
    let mut out = Codecs::default();
    for (name, codec, picture) in ENTRIES {
        if !init.windows(4).any(|w| w == name) {
            continue;
        }
        let t = Track {
            pid: 0,
            codec,
            language: None,
            special: false,
        };
        if picture {
            out.video.get_or_insert(t);
        } else {
            out.audio.push(t);
        }
    }
    (out.video.is_some() || !out.audio.is_empty()).then_some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn section(table: u8, body: &[u8]) -> Vec<u8> {
        let len = body.len() + 9;
        let mut s = vec![table, 0xb0 | (len >> 8) as u8, len as u8, 0, 1, 0xc1, 0, 0];
        s.extend_from_slice(body);
        let mut crc = u32::MAX;
        for b in &s {
            crc ^= u32::from(*b) << 24;
            for _ in 0..8 {
                crc = crc << 1 ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 };
            }
        }
        s.extend_from_slice(&crc.to_be_bytes());
        s
    }

    fn packets(pid: u16, section: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut data = vec![0u8];
        data.extend_from_slice(section);
        for (i, c) in data.chunks(184).enumerate() {
            let start = if i == 0 { 0x40 } else { 0 };
            out.extend([SYNC, start | (pid >> 8) as u8, pid as u8, 0x10]);
            out.extend_from_slice(c);
            out.resize(out.len().next_multiple_of(PACKET), 0xff);
        }
        out
    }

    /// PAT and PMT for these `(stream type, pid, descriptors)`.
    pub(crate) fn tables(streams: &[(u8, u16, &[u8])]) -> Vec<u8> {
        let mut out = packets(0, &section(0, &[0, 0, 0xe0, 0x10, 0, 1, 0xe1, 0]));
        let mut body = vec![0xe1, 0, 0xf0, 0];
        for (ty, pid, d) in streams {
            body.extend([
                *ty,
                0xe0 | (pid >> 8) as u8,
                *pid as u8,
                0xf0,
                d.len() as u8,
            ]);
            body.extend_from_slice(d);
        }
        out.extend(packets(0x100, &section(2, &body)));
        out
    }

    #[test]
    fn a_german_dvb_channel_is_read_in_any_chunk_size() {
        let ts = tables(&[
            (0x02, 0x101, &[]),
            (0x06, 0x105, &[0x0a, 4, b'm', b'i', b's', 3, 0x6a, 1, 0]),
            (0x03, 0x102, &[0x0a, 4, b'd', b'e', b'u', 0]),
            (0x06, 0x104, &[0x56, 5, b'd', b'e', b'u', 9, 0]),
        ]);
        for chunk in [1, 7, 188, 5000] {
            let mut r = TsReader::default();
            // Garbage first: a connection may start in the middle of a packet.
            r.feed(&[1, SYNC, 3]);
            let news = ts.chunks(chunk).filter(|c| r.feed(c)).count();
            assert_eq!(news, 1, "known once, then unchanged ({chunk})");
            let c = r.codecs().unwrap();
            assert_eq!(c.video.as_ref().unwrap().codec, "mpeg2video");
            let names: Vec<_> = c.audio.iter().map(|t| t.codec).collect();
            assert_eq!(names, ["ac3", "mp2"], "teletext is no sound");
            let main = c.main_audio().unwrap();
            assert_eq!((main.pid, main.language.as_deref()), (0x102, Some("deu")));
        }
    }

    #[test]
    fn a_format_change_is_noticed_and_a_broken_table_is_not_believed() {
        let mut r = TsReader::default();
        assert!(r.feed(&tables(&[(0x1b, 0x101, &[]), (0x0f, 0x102, &[])])));
        assert!(!r.feed(&tables(&[(0x1b, 0x101, &[]), (0x0f, 0x102, &[])])));
        let mut bad = tables(&[(0x24, 0x101, &[])]);
        bad[PACKET + 20] ^= 1;
        assert!(!r.feed(&bad), "the checksum does not fit");
        assert!(r.feed(&tables(&[(0x24, 0x101, &[])])));
        assert_eq!(r.codecs().unwrap().video.as_ref().unwrap().codec, "hevc");
    }

    #[test]
    fn an_init_segment_names_its_codecs() {
        let c = fmp4_codecs(b"....ftyp....avc1....ec-3").unwrap();
        assert_eq!(c.video.as_ref().unwrap().codec, "h264");
        assert_eq!(c.main_audio().unwrap().codec, "eac3");
        assert!(fmp4_codecs(b"<html>").is_none());
    }
}
