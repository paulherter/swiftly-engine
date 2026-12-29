//! Keyframe index from the Matroska/WebM `Cues` of the first video track: reads the header, the
//! seek head and the cues only (a few MB), never the clusters. Any doubt returns `None` and the
//! caller falls back to the full `ffprobe` packet scan.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::keyframes::KeyframeIndex;

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_SEEK_POS: u32 = 0x53AC;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESCALE: u32 = 0x2A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CLUSTER: u32 = 0x1F43_B675;

/// Largest body read into memory per element.
const MAX_CUES: u64 = 64 << 20;
const MAX_SMALL: u64 = 8 << 20;
/// More cues than this per second of video is no real index; fewer than one per `MAX_MEAN_GAP`
/// seconds is too sparse to cut copy segments from (the scan is exact).
const MAX_MEAN_GAP: f64 = 10.0;
/// One gap wider than this (cues per cluster, or a hole) also sends the file to the exact scan.
const MAX_GAP: f64 = 20.0;

/// Keyframe index from the cues of `file`, or `None` when it is no Matroska file, has no usable
/// cues or anything looks wrong.
pub fn index_from_cues(file: &Path) -> Option<KeyframeIndex> {
    let mut f = File::open(file).ok()?;
    index_from_reader(&mut f)
}

fn read_id<R: Read>(r: &mut R) -> Option<(u32, u64)> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b).ok()?;
    let len = b[0].leading_zeros() as usize + 1;
    if len > 4 {
        return None;
    }
    let mut v = u64::from(b[0]);
    for _ in 1..len {
        r.read_exact(&mut b).ok()?;
        v = (v << 8) | u64::from(b[0]);
    }
    Some((v as u32, len as u64))
}

/// `(size, length of the size field)`; size `None` is "unknown".
fn read_size<R: Read>(r: &mut R) -> Option<(Option<u64>, u64)> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b).ok()?;
    let len = b[0].leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let mut v = u64::from(b[0]) & ((1u64 << (8 - len)) - 1);
    let mut all_ones = v == (1u64 << (8 - len)) - 1;
    for _ in 1..len {
        r.read_exact(&mut b).ok()?;
        all_ones &= b[0] == 0xFF;
        v = (v << 8) | u64::from(b[0]);
    }
    Some(((!all_ones).then_some(v), len as u64))
}

struct Header {
    id: u32,
    size: Option<u64>,
    len: u64,
}

fn read_header<R: Read>(r: &mut R) -> Option<Header> {
    let (id, a) = read_id(r)?;
    let (size, b) = read_size(r)?;
    Some(Header {
        id,
        size,
        len: a + b,
    })
}

/// Direct children of an element body; `None` on truncation or unknown sizes.
fn children(mut buf: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let mut cur = std::io::Cursor::new(buf);
        let h = read_header(&mut cur)?;
        let start = usize::try_from(h.len).ok()?;
        let size = usize::try_from(h.size?).ok()?;
        let end = start.checked_add(size)?;
        out.push((h.id, buf.get(start..end)?));
        buf = &buf[end..];
    }
    Some(out)
}

fn uint(b: &[u8]) -> Option<u64> {
    if b.is_empty() || b.len() > 8 {
        return None;
    }
    Some(b.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x)))
}

fn float(b: &[u8]) -> Option<f64> {
    match b.len() {
        4 => Some(f64::from(f32::from_be_bytes(b.try_into().ok()?))),
        8 => Some(f64::from_be_bytes(b.try_into().ok()?)),
        _ => None,
    }
}

fn read_body<R: Read>(r: &mut R, size: u64, max: u64) -> Option<Vec<u8>> {
    if size > max {
        return None;
    }
    // Grow with what the file really holds: a forged size must not reserve 64 MB up front.
    let mut v = Vec::new();
    r.take(size).read_to_end(&mut v).ok()?;
    (v.len() as u64 == size).then_some(v)
}

#[derive(Default)]
struct Found {
    info: Option<Vec<u8>>,
    tracks: Option<Vec<u8>>,
    cues: Option<Vec<u8>>,
    /// Absolute offsets named by the seek head: (info, tracks, cues).
    at: [Option<u64>; 3],
}

impl Found {
    fn complete(&self) -> bool {
        self.info.is_some() && self.tracks.is_some() && self.cues.is_some()
    }

    fn take(&mut self, id: u32, body: Vec<u8>) {
        match id {
            ID_INFO => self.info = Some(body),
            ID_TRACKS => self.tracks = Some(body),
            ID_CUES => self.cues = Some(body),
            _ => {}
        }
    }
}

fn slot(id: u32) -> Option<usize> {
    match id {
        ID_INFO => Some(0),
        ID_TRACKS => Some(1),
        ID_CUES => Some(2),
        _ => None,
    }
}

fn index_from_reader<R: Read + Seek>(r: &mut R) -> Option<KeyframeIndex> {
    r.seek(SeekFrom::Start(0)).ok()?;
    let h = read_header(r)?;
    if h.id != ID_EBML {
        return None;
    }
    r.seek(SeekFrom::Current(i64::try_from(h.size?).ok()?))
        .ok()?;
    let seg = read_header(r)?;
    if seg.id != ID_SEGMENT {
        return None;
    }
    let seg_start = r.stream_position().ok()?;
    let mut f = Found::default();
    // Walk the top-level elements in front of the first cluster, reading only the three we need.
    for _ in 0..10_000 {
        let pos = r.stream_position().ok()?;
        let Some(h) = read_header(r) else { break };
        if h.id == ID_CLUSTER {
            break;
        }
        let size = h.size?;
        match h.id {
            ID_SEEK_HEAD => {
                let body = read_body(r, size, MAX_SMALL)?;
                for (id, c) in children(&body)? {
                    if id != ID_SEEK {
                        continue;
                    }
                    let (mut sid, mut spos) = (None, None);
                    for (cid, cb) in children(c)? {
                        match cid {
                            ID_SEEK_ID => sid = uint(cb),
                            ID_SEEK_POS => spos = uint(cb),
                            _ => {}
                        }
                    }
                    if let (Some(i), Some(p)) = (sid, spos)
                        && let Some(s) = u32::try_from(i).ok().and_then(slot)
                    {
                        f.at[s] = seg_start.checked_add(p);
                    }
                }
            }
            ID_INFO | ID_TRACKS => {
                let body = read_body(r, size, MAX_SMALL)?;
                f.take(h.id, body);
            }
            ID_CUES => {
                let body = read_body(r, size, MAX_CUES)?;
                f.take(h.id, body);
            }
            _ => {
                r.seek(SeekFrom::Start(pos + h.len + size)).ok()?;
            }
        }
        if f.complete() {
            break;
        }
    }
    // Elements behind the clusters (cues at the end of the file) are found by the seek head.
    for (i, want) in [ID_INFO, ID_TRACKS, ID_CUES].into_iter().enumerate() {
        let missing = match want {
            ID_INFO => f.info.is_none(),
            ID_TRACKS => f.tracks.is_none(),
            _ => f.cues.is_none(),
        };
        if !missing {
            continue;
        }
        r.seek(SeekFrom::Start(f.at[i]?)).ok()?;
        let h = read_header(r)?;
        if h.id != want {
            return None;
        }
        let max = if want == ID_CUES { MAX_CUES } else { MAX_SMALL };
        let body = read_body(r, h.size?, max)?;
        f.take(want, body);
    }
    build(&f.info?, &f.tracks?, &f.cues?)
}

fn build(info: &[u8], tracks: &[u8], cues: &[u8]) -> Option<KeyframeIndex> {
    let mut scale = 1_000_000u64;
    let mut dur_units = None;
    for (id, b) in children(info)? {
        match id {
            ID_TIMESCALE => scale = uint(b)?,
            ID_DURATION => dur_units = float(b),
            _ => {}
        }
    }
    let to_secs = scale as f64 / 1e9;
    let duration = dur_units? * to_secs;
    if !duration.is_finite() || duration <= 0.0 || scale == 0 {
        return None;
    }
    let mut video = None;
    for (id, b) in children(tracks)? {
        if id != ID_TRACK_ENTRY {
            continue;
        }
        let (mut num, mut kind) = (None, None);
        for (cid, cb) in children(b)? {
            match cid {
                ID_TRACK_NUMBER => num = uint(cb),
                ID_TRACK_TYPE => kind = uint(cb),
                _ => {}
            }
        }
        if kind == Some(1) {
            video = num;
            break;
        }
    }
    let video = video?;
    let mut kf = Vec::new();
    for (id, b) in children(cues)? {
        if id != ID_CUE_POINT {
            continue;
        }
        let mut time = None;
        let mut on_video = false;
        for (cid, cb) in children(b)? {
            match cid {
                ID_CUE_TIME => time = uint(cb),
                ID_CUE_TRACK_POS => {
                    for (tid, tb) in children(cb)? {
                        if tid == ID_CUE_TRACK && uint(tb) == Some(video) {
                            on_video = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if on_video {
            kf.push(time? as f64 * to_secs);
        }
    }
    kf.sort_by(f64::total_cmp);
    kf.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let (first, last) = (*kf.first()?, *kf.last()?);
    // Too few entries, none near the start or beyond the end: not trustworthy.
    if kf.len() < 2
        || first > MAX_MEAN_GAP
        || last > duration + 1.0
        || duration / (kf.len() as f64) > MAX_MEAN_GAP
        || kf.windows(2).any(|w| w[1] - w[0] > MAX_GAP)
        || duration - last > MAX_GAP
    {
        return None;
    }
    Some(KeyframeIndex {
        keyframes: kf,
        duration,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::Cursor;

    fn id_bytes(id: u32) -> Vec<u8> {
        id.to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect()
    }

    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = id_bytes(id);
        let n = body.len() as u64;
        // 8-byte size: marker 0x01 + 7 bytes
        v.push(0x01);
        v.extend_from_slice(&n.to_be_bytes()[1..]);
        v.extend_from_slice(body);
        v
    }

    fn uel(id: u32, n: u64) -> Vec<u8> {
        el(id, &n.to_be_bytes())
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    fn cues(times: &[u64], track: u64) -> Vec<u8> {
        let pts: Vec<Vec<u8>> = times
            .iter()
            .map(|t| {
                el(
                    ID_CUE_POINT,
                    &cat(&[
                        uel(ID_CUE_TIME, *t),
                        el(
                            ID_CUE_TRACK_POS,
                            &cat(&[uel(ID_CUE_TRACK, track), uel(0xF1, 99)]),
                        ),
                    ]),
                )
            })
            .collect();
        el(ID_CUES, &cat(&pts))
    }

    fn info(duration_ms: f64) -> Vec<u8> {
        el(
            ID_INFO,
            &cat(&[
                uel(ID_TIMESCALE, 1_000_000),
                el(ID_DURATION, &duration_ms.to_be_bytes()),
            ]),
        )
    }

    fn tracks() -> Vec<u8> {
        let entry = |n, t| {
            el(
                ID_TRACK_ENTRY,
                &cat(&[uel(ID_TRACK_NUMBER, n), uel(ID_TRACK_TYPE, t)]),
            )
        };
        el(ID_TRACKS, &cat(&[entry(1, 2), entry(2, 1)]))
    }

    fn file(segment_body: &[Vec<u8>]) -> Vec<u8> {
        cat(&[
            el(ID_EBML, &uel(0x4282, 1)),
            el(ID_SEGMENT, &cat(segment_body)),
        ])
    }

    fn times(n: u64, step_ms: u64) -> Vec<u64> {
        (0..n).map(|i| i * step_ms).collect()
    }

    #[test]
    fn reads_the_cues_of_the_first_video_track() {
        let t = times(30, 4000);
        let data = file(&[
            info(120_000.0),
            tracks(),
            cues(&t, 2),
            el(ID_CLUSTER, &uel(0xE7, 0)),
        ]);
        let idx = index_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(idx.keyframes.len(), 30);
        assert!((idx.keyframes[1] - 4.0).abs() < 1e-9);
        assert!((idx.duration - 120.0).abs() < 1e-9);
    }

    #[test]
    fn cues_of_another_track_give_nothing() {
        let data = file(&[info(120_000.0), tracks(), cues(&times(30, 4000), 1)]);
        assert!(index_from_reader(&mut Cursor::new(data)).is_none());
    }

    #[test]
    fn cues_behind_the_clusters_are_found_by_the_seek_head() {
        let (i, t, c) = (info(120_000.0), tracks(), cues(&times(30, 4000), 2));
        let cluster = el(ID_CLUSTER, &uel(0xE7, 0));
        // Seek entries have a fixed size, so the head size does not depend on the offsets.
        let head = |p: u64| {
            let seek = |id: u32, pos: u64| {
                el(
                    ID_SEEK,
                    &cat(&[el(ID_SEEK_ID, &id_bytes(id)), uel(ID_SEEK_POS, pos)]),
                )
            };
            el(ID_SEEK_HEAD, &cat(&[seek(ID_CUES, p)]))
        };
        let hl = head(0).len() as u64;
        let cues_at = hl + i.len() as u64 + t.len() as u64 + cluster.len() as u64;
        let data = file(&[head(cues_at), i, t, cluster, c]);
        let idx = index_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(idx.keyframes.len(), 30);
    }

    #[test]
    fn sparse_cues_fall_back() {
        let data = file(&[info(600_000.0), tracks(), cues(&times(10, 60_000), 2)]);
        assert!(index_from_reader(&mut Cursor::new(data)).is_none());
    }

    #[test]
    fn one_wide_gap_falls_back_although_the_mean_is_fine() {
        // 2 s cues with a 60 s hole in the middle: mean gap ~2.6 s, one gap 60 s.
        let mut t = times(100, 2000);
        t.extend((0..100).map(|i| 260_000 + i * 2000));
        let data = file(&[info(460_000.0), tracks(), cues(&t, 2)]);
        assert!(index_from_reader(&mut Cursor::new(data)).is_none());
    }

    #[test]
    fn a_truncated_file_gives_none_at_every_length() {
        let data = file(&[
            info(120_000.0),
            tracks(),
            cues(&times(30, 4000), 2),
            el(ID_CLUSTER, &uel(0xE7, 0)),
        ]);
        // Cutting inside the cluster that follows the cues still leaves a complete index.
        let cluster_len = el(ID_CLUSTER, &uel(0xE7, 0)).len();
        for n in 0..data.len() - cluster_len {
            assert!(
                index_from_reader(&mut Cursor::new(data[..n].to_vec())).is_none(),
                "len {n}"
            );
        }
    }

    #[test]
    fn not_matroska_gives_none() {
        assert!(
            index_from_reader(&mut Cursor::new(b"\x00\x00\x00\x18ftypmp42".to_vec())).is_none()
        );
        assert!(index_from_reader(&mut Cursor::new(Vec::new())).is_none());
    }

    #[test]
    fn sizes_decode() {
        let mut c = Cursor::new(vec![0x81]);
        assert_eq!(read_size(&mut c), Some((Some(1), 1)));
        let mut c = Cursor::new(vec![0xFF]);
        assert_eq!(read_size(&mut c), Some((None, 1)));
        let mut c = Cursor::new(vec![0x40, 0x02]);
        assert_eq!(read_size(&mut c), Some((Some(2), 2)));
    }
}
