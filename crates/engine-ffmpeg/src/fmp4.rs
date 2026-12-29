//! Splits a segment file written by ffmpeg's segment muxer (`ftyp moov (moof mdat)+ mfra`) into
//! the init part (`ftyp`+`moov`) and the media part (`moof ... mdat`, no `mfra`).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub init: Vec<u8>,
    pub body_start: u64,
    pub body_len: u64,
}

/// Reads only box headers (and the init boxes); `None` when the file is not a complete fMP4
/// segment (no `moof`, truncated box).
pub fn split(path: &Path) -> Option<Split> {
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let mut pos = 0u64;
    let mut init = Vec::new();
    let mut body_start = None;
    let mut body_end = 0u64;
    while pos + 8 <= size {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 8];
        f.read_exact(&mut h).ok()?;
        let mut len = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        let kind = [h[4], h[5], h[6], h[7]];
        if len == 1 {
            let mut x = [0u8; 8];
            f.read_exact(&mut x).ok()?;
            len = u64::from_be_bytes(x);
        } else if len == 0 {
            len = size - pos;
        }
        if len < 8 || pos + len > size {
            return None;
        }
        match &kind {
            b"ftyp" | b"moov" => {
                if len > (1 << 20) {
                    return None;
                }
                f.seek(SeekFrom::Start(pos)).ok()?;
                let mut b = vec![0u8; len as usize];
                f.read_exact(&mut b).ok()?;
                init.extend(b);
            }
            b"moof" | b"mdat" | b"styp" | b"sidx" => {
                body_start.get_or_insert(pos);
                body_end = pos + len;
            }
            _ => {}
        }
        pos += len;
    }
    let body_start = body_start?;
    (!init.is_empty() && body_end > body_start).then_some(Split {
        init,
        body_start,
        body_len: body_end - body_start,
    })
}
