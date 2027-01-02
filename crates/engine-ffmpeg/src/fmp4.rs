//! Splits a segment file written by ffmpeg's segment muxer (`ftyp moov (moof mdat)+ mfra`) into
//! the init part (`ftyp`+`moov`) and the media part (`moof ... mdat`, no `mfra`), and puts the
//! picture back where the sound says it is ([`align_picture`]).

use std::io::{Read, Seek, SeekFrom, Write};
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
    drop_video_edits(&mut init);
    (!init.is_empty() && body_end > body_start).then_some(Split {
        init,
        body_start,
        body_len: body_end - body_start,
    })
}

/// How the times of the picture are written into a piece (see [`align_picture`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The start is the time of decoding, no delay is negative: every player reads it alike.
    Plain,
    /// The start is the time the first picture is shown, delays may be negative. For hls.js in our web
    /// player, which sets the clock of the film by the start: in the plain form the film would run one or
    /// two pictures late against the subtitles the page draws.
    Shown,
}

/// Puts the picture of a piece on the time its player reads.
///
/// With B-frames a picture is decoded before it is shown. ffmpeg writes the time the first picture is
/// SHOWN as the start of the piece (`tfdt`, a decode time) and leaves the rest to the reader:
/// - ffmpeg 7 writes negative delays. Browsers read them as meant, players built on ffmpeg move the
///   whole picture back by the largest one, so there the sound runs one or two pictures ahead.
/// - ffmpeg 9 writes positive delays and an edit list that players of pieces do not read.
///
/// The edit list struck out also says that the file is done: a second run changes nothing. After an
/// error the piece is half done and no longer fit to be served.
pub fn align_picture(path: &Path, form: Form) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let size = f.metadata()?.len();
    // The video track, and where the name of its edit list stands.
    let mut video: Option<(u32, u64)> = None;
    // Every `moof` with its place in the file.
    let mut heads: Vec<(u64, Vec<u8>, Vec<Run>)> = Vec::new();
    let mut pos = 0u64;
    while pos + 8 <= size {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        let n = (size - pos).min(16) as usize;
        f.read_exact(&mut h[..n])?;
        let len = match be32(&h, 0).unwrap_or(0) {
            0 => size - pos,
            1 => u64::from_be_bytes(h[8..].try_into().unwrap_or_default()),
            l => u64::from(l),
        };
        if len < 8 || len > size - pos {
            break;
        }
        let kind = &h[4..8];
        if (kind == b"moov" || kind == b"moof") && len <= MAX_HEAD {
            let mut b = vec![0u8; len as usize];
            f.seek(SeekFrom::Start(pos))?;
            f.read_exact(&mut b)?;
            if kind == b"moov" {
                video = video_track(&b).zip(video_edits(&b).map(|e| pos + e as u64 + 4));
            } else if let Some((id, _)) = video {
                let runs = picture_runs(&b, id);
                heads.push((pos, b, runs));
            }
        }
        pos += len;
    }
    let Some((_, edits)) = video else {
        return Ok(());
    };
    let runs = || heads.iter().flat_map(|(.., r)| r);
    let delays = || runs().flat_map(|r| r.delays.iter().map(|d| i64::from(d.1)));
    let (Some(first), Some(least)) = (delays().next(), delays().min()) else {
        return Ok(());
    };
    // What comes off the start and what is added to every delay: together always minus `first`, so the
    // first picture is shown when the start said.
    let (back, add) = match form {
        Form::Plain => ((first - least).unsigned_abs(), -least),
        Form::Shown => (0, -first),
    };
    // A start before zero cannot be written; ffmpeg moves both tracks up instead of making one.
    if (back == 0 && add == 0) || runs().any(|r| r.start < back) {
        return Ok(());
    }
    for (pos, b, runs) in &mut heads {
        for r in runs.iter() {
            let v = r.start - back;
            match r.wide {
                true => b[r.at..r.at + 8].copy_from_slice(&v.to_be_bytes()),
                false => b[r.at..r.at + 4].copy_from_slice(&(v as u32).to_be_bytes()),
            }
            for &at in &r.versions {
                // Delays with a sign; small ones without one mean the same.
                b[at] = 1;
            }
            for &(at, d) in &r.delays {
                let d = i32::try_from(i64::from(d) + add).unwrap_or(d);
                b[at..at + 4].copy_from_slice(&d.to_be_bytes());
            }
        }
        f.seek(SeekFrom::Start(*pos))?;
        f.write_all(b)?;
    }
    f.seek(SeekFrom::Start(edits))?;
    f.write_all(b"free")?;
    f.flush()
}

const MAX_HEAD: u64 = 16 << 20;

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The boxes inside `b[from..to]` as (kind, start of the box, end of the box).
fn boxes(b: &[u8], from: usize, to: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut p = from;
    while p + 8 <= to {
        let Some(len) = be32(b, p).map(|l| l as usize) else {
            break;
        };
        if len < 8 || p + len > to {
            break;
        }
        out.push(([b[p + 4], b[p + 5], b[p + 6], b[p + 7]], p, p + len));
        p += len;
    }
    out
}

fn child(b: &[u8], (from, to): (usize, usize), kind: &[u8; 4]) -> Option<(usize, usize)> {
    boxes(b, from + 8, to)
        .into_iter()
        .find(|(k, ..)| k == kind)
        .map(|(_, s, e)| (s, e))
}

fn video_trak(moov: &[u8]) -> Option<(usize, usize)> {
    boxes(moov, 8, moov.len())
        .into_iter()
        .filter(|(k, ..)| k == b"trak")
        .map(|(_, s, e)| (s, e))
        .find(|&t| {
            child(moov, t, b"mdia")
                .and_then(|m| child(moov, m, b"hdlr"))
                .is_some_and(|(s, _)| moov.get(s + 16..s + 20) == Some(b"vide"))
        })
}

fn video_track(moov: &[u8]) -> Option<u32> {
    let (s, _) = child(moov, video_trak(moov)?, b"tkhd")?;
    // Version 1 has 64-bit times before the id.
    be32(moov, s + if moov.get(s + 8) == Some(&1) { 28 } else { 20 })
}

fn video_edits(moov: &[u8]) -> Option<usize> {
    child(moov, video_trak(moov)?, b"edts").map(|(s, _)| s)
}

/// One init serves the pieces of every run, whose start times are already right: its edit list must
/// not move the picture a second time.
fn drop_video_edits(init: &mut [u8]) {
    let Some((_, s, e)) = boxes(init, 0, init.len())
        .into_iter()
        .find(|(k, ..)| k == b"moov")
    else {
        return;
    };
    if let Some(at) = video_edits(&init[s..e]) {
        init[s + at + 4..s + at + 8].copy_from_slice(b"free");
    }
}

struct Run {
    /// Where the start time stands in the `moof`.
    at: usize,
    wide: bool,
    start: u64,
    /// Place in the `moof` and value of every picture's delay between decoding and showing.
    delays: Vec<(usize, i32)>,
    /// Where the version of every box of delays stands.
    versions: Vec<usize>,
}

fn picture_runs(moof: &[u8], video: u32) -> Vec<Run> {
    boxes(moof, 8, moof.len())
        .into_iter()
        .filter(|(k, ..)| k == b"traf")
        .filter_map(|(_, s, e)| {
            let t = (s, e);
            let (h, _) = child(moof, t, b"tfhd")?;
            if be32(moof, h + 12)? != video {
                return None;
            }
            let (d, _) = child(moof, t, b"tfdt")?;
            let at = d + 12;
            let wide = *moof.get(d + 8)? != 0;
            let hi = u64::from(be32(moof, at)?);
            let start = match wide {
                true => hi << 32 | u64::from(be32(moof, at + 4)?),
                false => hi,
            };
            let mut delays = Vec::new();
            let mut versions = Vec::new();
            for (_, r, end) in boxes(moof, s + 8, e)
                .into_iter()
                .filter(|(k, ..)| k == b"trun")
            {
                let (flags, n) = (be32(moof, r + 8)?, be32(moof, r + 12)? as usize);
                if flags & 0x800 == 0 {
                    continue;
                }
                versions.push(r + 8);
                let has = |bit: u32| usize::from(flags & bit != 0) * 4;
                let first = r + 16 + has(0x1) + has(0x4);
                let before = has(0x100) + has(0x200) + has(0x400);
                delays.extend(
                    (0..n)
                        .map(|i| first + i * (before + 4) + before)
                        .take_while(|at| at + 4 <= end)
                        .filter_map(|at| Some((at, be32(moof, at)? as i32))),
                );
            }
            Some(Run {
                at,
                wide,
                start,
                delays,
                versions,
            })
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = (body.len() as u32 + 8).to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(body);
        b
    }

    /// A piece with one picture track that starts at `start`, as ffmpeg writes it.
    fn piece(start: u64, delays: &[i32]) -> tempfile::NamedTempFile {
        let hdlr = bx(b"hdlr", &[[0; 8].as_slice(), b"vide", &[0; 12]].concat());
        let tkhd = bx(
            b"tkhd",
            &[[0; 12].as_slice(), &[0, 0, 0, 1], &[0; 68]].concat(),
        );
        let edts = bx(b"edts", &bx(b"elst", &[0; 20]));
        let trak = [tkhd, edts, bx(b"mdia", &hdlr)].concat();
        let tfhd = bx(b"tfhd", &[0, 2, 0, 0, 0, 0, 0, 1]);
        let tfdt = bx(
            b"tfdt",
            &[[1, 0, 0, 0].as_slice(), &start.to_be_bytes()].concat(),
        );
        // Size and delay of every picture.
        let mut trun = vec![0, 0, 0x0a, 0x01];
        trun.extend((delays.len() as u32).to_be_bytes());
        trun.extend([0; 4]);
        for d in delays {
            trun.extend([0, 0, 0, 7]);
            trun.extend(d.to_be_bytes());
        }
        let traf = [tfhd, tfdt, bx(b"trun", &trun)].concat();
        let file = [
            bx(b"ftyp", b"iso6"),
            bx(b"moov", &bx(b"trak", &trak)),
            bx(b"moof", &bx(b"traf", &traf)),
            bx(b"mdat", b"pictures"),
        ];
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), file.concat()).unwrap();
        f
    }

    fn times(f: &Path) -> (u64, Vec<i32>) {
        let b = std::fs::read(f).unwrap();
        let (_, s, e) = boxes(&b, 0, b.len())
            .into_iter()
            .find(|(k, ..)| k == b"moof")
            .unwrap();
        let r = picture_runs(&b[s..e], 1).remove(0);
        (r.start, r.delays.iter().map(|d| d.1).collect())
    }

    #[test]
    fn both_ways_of_ffmpeg_become_the_same_times() {
        // As ffmpeg 7 and as ffmpeg 9 write the same pictures; the first one is shown at 1000.
        for delays in [[0, 150, 0, -80, -40], [80, 230, 80, 0, 40]] {
            for (form, want) in [
                (Form::Plain, (920, vec![80, 230, 80, 0, 40])),
                (Form::Shown, (1000, vec![0, 150, 0, -80, -40])),
            ] {
                let f = piece(1000, &delays);
                align_picture(f.path(), form).unwrap();
                assert_eq!(times(f.path()), want, "{form:?} of {delays:?}");
                align_picture(f.path(), form).unwrap();
                assert_eq!(
                    times(f.path()),
                    want,
                    "a second run, {form:?} of {delays:?}"
                );
            }
        }
    }

    /// The last piece of a film may hold one picture, and that had its delay counted twice.
    #[test]
    fn pictures_that_all_wait_alike_wait_no_longer() {
        for form in [Form::Plain, Form::Shown] {
            for delays in [vec![80], vec![80, 80, 80]] {
                let f = piece(1000, &delays);
                align_picture(f.path(), form).unwrap();
                assert_eq!(times(f.path()), (1000, vec![0; delays.len()]));
            }
        }
    }

    #[test]
    fn a_broken_piece_is_left_alone() {
        let f = piece(1000, &[80, 0]);
        let whole = std::fs::read(f.path()).unwrap();
        for n in 0..whole.len() {
            std::fs::write(f.path(), &whole[..n]).unwrap();
            let _ = align_picture(f.path(), Form::Plain);
            assert_eq!(std::fs::read(f.path()).unwrap().len(), n);
        }
        // A start before the delay cannot be moved back.
        let f = piece(40, &[80, 0]);
        align_picture(f.path(), Form::Plain).unwrap();
        assert_eq!(times(f.path()), (40, vec![80, 0]));
    }
}
