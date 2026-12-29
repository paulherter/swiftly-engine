//! Photo header reader: date taken, camera, orientation and pixel size from the first bytes of
//! a JPEG, PNG, GIF, WebP or HEIC file. No decoding, no dependency; every read is bounds
//! checked and a damaged header gives less data, never a panic.

use std::io::Read;
use std::path::Path;

use engine_domain::PhotoExif;

/// How much of a file is looked at (EXIF sits in the first segments).
pub const HEAD_BYTES: usize = 256 * 1024;

/// Reads the header of the file at `path`. `None` when it is no photo format we know.
pub fn read_photo(path: &Path) -> Option<PhotoExif> {
    let mut head = Vec::with_capacity(HEAD_BYTES);
    std::fs::File::open(path)
        .ok()?
        .take(HEAD_BYTES as u64)
        .read_to_end(&mut head)
        .ok()?;
    parse_photo(&head)
}

/// Reads a photo header already in memory.
pub fn parse_photo(b: &[u8]) -> Option<PhotoExif> {
    let mut out = PhotoExif::default();
    if b.starts_with(&[0xFF, 0xD8]) {
        jpeg(b, &mut out);
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        if b.len() >= 24 {
            out.width = be32(b, 16);
            out.height = be32(b, 20);
        }
        // An `eXIf` chunk may follow.
        if let Some(i) = find(b, b"eXIf") {
            tiff(b.get(i + 4..)?, &mut out);
        }
    } else if b.starts_with(b"GIF8") {
        out.width = le16(b, 6).map(u32::from);
        out.height = le16(b, 8).map(u32::from);
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        webp(b, &mut out);
    } else if b.len() >= 12 && &b[4..8] == b"ftyp" {
        heic(b, &mut out);
    } else {
        return None;
    }
    Some(out)
}

fn be16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn le16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn jpeg(b: &[u8], out: &mut PhotoExif) {
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            break;
        }
        let marker = b[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            i += 2;
            continue;
        }
        let Some(len) = be16(b, i + 2).map(usize::from) else {
            break;
        };
        let body = b.get(i + 4..i + 2 + len).unwrap_or(&[]);
        match marker {
            0xE1 if body.starts_with(b"Exif\0\0") => tiff(&body[6..], out),
            // Start of frame (not DHT, JPG, DAC): precision, height, width.
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                if out.width.is_none() {
                    out.height = be16(body, 1).map(u32::from);
                    out.width = be16(body, 3).map(u32::from);
                }
                // The EXIF segment comes first; a frame header ends the useful part.
                return;
            }
            0xDA => return,
            _ => {}
        }
        i += 2 + len;
    }
}

fn webp(b: &[u8], out: &mut PhotoExif) {
    match b.get(12..16) {
        Some(b"VP8X") => {
            let w = b
                .get(24..27)
                .map(|x| u32::from(x[0]) | u32::from(x[1]) << 8 | u32::from(x[2]) << 16);
            let h = b
                .get(27..30)
                .map(|x| u32::from(x[0]) | u32::from(x[1]) << 8 | u32::from(x[2]) << 16);
            out.width = w.map(|v| v + 1);
            out.height = h.map(|v| v + 1);
        }
        Some(b"VP8 ") => {
            out.width = le16(b, 26).map(|v| u32::from(v & 0x3FFF));
            out.height = le16(b, 28).map(|v| u32::from(v & 0x3FFF));
        }
        Some(b"VP8L") => {
            if let Some(x) = b.get(21..25) {
                let v = u32::from_le_bytes([x[0], x[1], x[2], x[3]]);
                out.width = Some((v & 0x3FFF) + 1);
                out.height = Some(((v >> 14) & 0x3FFF) + 1);
            }
        }
        _ => {}
    }
    if let Some(i) = find(b, b"EXIF") {
        let start = i + 8;
        let body = b.get(start..).unwrap_or(&[]);
        tiff(body.strip_prefix(b"Exif\0\0").unwrap_or(body), out);
    }
}

/// HEIC keeps the pixel size in an `ispe` box and the EXIF block as an item that starts with a
/// 4-byte offset in front of the TIFF header.
fn heic(b: &[u8], out: &mut PhotoExif) {
    if let Some(i) = find(b, b"ispe") {
        out.width = be32(b, i + 8);
        out.height = be32(b, i + 12);
    }
    for magic in [&b"MM\0*"[..], &b"II*\0"[..]] {
        if let Some(i) = find(b, magic)
            && i >= 4
            && b[i - 4..i] == [0, 0, 0, 6]
        {
            tiff(&b[i..], out);
            return;
        }
    }
    if let Some(i) = find(b, b"Exif\0\0") {
        tiff(&b[i + 6..], out);
    }
}

/// A TIFF block: IFD0 (make, model, orientation, date), the EXIF IFD (date taken, size, lens
/// numbers) and the GPS IFD.
fn tiff(t: &[u8], out: &mut PhotoExif) {
    let little = match t.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return,
    };
    let u16_at = |i: usize| if little { le16(t, i) } else { be16(t, i) };
    let u32_at = |i: usize| {
        let x: [u8; 4] = t.get(i..i.checked_add(4)?)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(x)
        } else {
            u32::from_be_bytes(x)
        })
    };
    if u16_at(2) != Some(42) {
        return;
    }
    let value_at = |count: usize, size: usize, at: usize| -> Option<usize> {
        if count.checked_mul(size)? <= 4 {
            Some(at)
        } else {
            Some(u32_at(at)? as usize)
        }
    };
    let text = |ty: u16, count: usize, at: usize| -> Option<String> {
        if ty != 2 {
            return None;
        }
        let off = value_at(count, 1, at)?;
        let raw = t.get(off..off.checked_add(count)?)?;
        let s = String::from_utf8_lossy(raw);
        let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        (!s.is_empty()).then(|| s.to_owned())
    };
    // The `n`-th rational (type 5 unsigned, 10 signed) of an entry.
    let rational = |ty: u16, count: usize, at: usize, n: usize| -> Option<f64> {
        if !matches!(ty, 5 | 10) || n >= count {
            return None;
        }
        let off = value_at(count, 8, at)? + n * 8;
        let num = u32_at(off)?;
        let den = u32_at(off + 4)?;
        if den == 0 {
            return None;
        }
        let num = if ty == 10 {
            f64::from(num as i32)
        } else {
            f64::from(num)
        };
        let den = if ty == 10 {
            f64::from(den as i32)
        } else {
            f64::from(den)
        };
        Some(num / den)
    };
    let mut exif_ifd = None;
    let mut gps_ifd = None;
    let mut dated = None;
    let (mut lat, mut lon, mut lat_ref, mut lon_ref, mut alt_below) =
        (None, None, None, None, false);
    // 0 = IFD0, 1 = EXIF IFD, 2 = GPS IFD.
    let mut ifds = vec![(u32_at(4).map(|v| v as usize), 0u8)];
    let mut rounds = 0;
    while let Some((Some(ifd), which)) = ifds.pop() {
        rounds += 1;
        if rounds > 6 {
            break;
        }
        let n = usize::from(u16_at(ifd).unwrap_or(0)).min(256);
        for k in 0..n {
            let e = ifd + 2 + k * 12;
            let (Some(tag), Some(ty), Some(count)) = (u16_at(e), u16_at(e + 2), u32_at(e + 4))
            else {
                break;
            };
            let count = count as usize;
            let val = e + 8;
            let dms = || -> Option<f64> {
                let d = rational(ty, count, val, 0)?;
                let m = rational(ty, count, val, 1)?;
                let s = rational(ty, count, val, 2)?;
                Some(d + m / 60.0 + s / 3600.0)
            };
            match (which, tag) {
                (0, 0x010F) => out.make = out.make.take().or_else(|| text(ty, count, val)),
                (0, 0x0110) => out.model = out.model.take().or_else(|| text(ty, count, val)),
                (0, 0x0131) => out.software = out.software.take().or_else(|| text(ty, count, val)),
                (0, 0x0112) => {
                    out.orientation = u16_at(val)
                        .and_then(|v| u8::try_from(v).ok())
                        .filter(|v| (1..=8).contains(v));
                }
                (0, 0x0132) => dated = text(ty, count, val),
                (0, 0x8769) => exif_ifd = u32_at(val).map(|v| v as usize),
                (0, 0x8825) => gps_ifd = u32_at(val).map(|v| v as usize),
                (1, 0x9003) => {
                    if let Some(d) = text(ty, count, val) {
                        out.taken_ms = parse_date(&d);
                    }
                }
                (1, 0xA002) => out.width = out.width.or(num(&u16_at, &u32_at, ty, val)),
                (1, 0xA003) => out.height = out.height.or(num(&u16_at, &u32_at, ty, val)),
                (1, 0x829A) => out.exposure_time = rational(ty, count, val, 0),
                (1, 0x829D) => out.aperture = rational(ty, count, val, 0),
                (1, 0x920A) => out.focal_length = rational(ty, count, val, 0),
                (1, 0x8827) => out.iso = u16_at(val).map(u32::from).filter(|v| *v > 0),
                (2, 0x0001) => lat_ref = text(ty, count, val),
                (2, 0x0002) => lat = dms(),
                (2, 0x0003) => lon_ref = text(ty, count, val),
                (2, 0x0004) => lon = dms(),
                (2, 0x0005) => alt_below = t.get(val).copied() == Some(1),
                (2, 0x0006) => out.altitude = rational(ty, count, val, 0),
                _ => {}
            }
        }
        if which == 0 {
            if let Some(x) = exif_ifd.take() {
                ifds.push((Some(x), 1));
            }
            if let Some(x) = gps_ifd.take() {
                ifds.push((Some(x), 2));
            }
        }
    }
    if let (Some(a), Some(b)) = (lat, lon) {
        let south = lat_ref.as_deref().is_some_and(|r| r.starts_with('S'));
        let west = lon_ref.as_deref().is_some_and(|r| r.starts_with('W'));
        out.latitude = Some(if south { -a } else { a });
        out.longitude = Some(if west { -b } else { b });
    }
    if alt_below {
        out.altitude = out.altitude.map(|a| -a);
    }
    if out.taken_ms.is_none() {
        out.taken_ms = dated.and_then(|d| parse_date(&d));
    }
}

fn num(
    u16_at: &dyn Fn(usize) -> Option<u16>,
    u32_at: &dyn Fn(usize) -> Option<u32>,
    ty: u16,
    at: usize,
) -> Option<u32> {
    match ty {
        3 => u16_at(at).map(u32::from),
        4 => u32_at(at),
        _ => None,
    }
}

/// `YYYY:MM:DD HH:MM:SS` as Unix ms, the clock read as UTC.
pub fn parse_date(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r)?.parse().ok() };
    let (y, mo, d, h, mi, se) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 || y < 1 {
        return None;
    }
    let y2 = y - i64::from(mo <= 2);
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + se * 1000)
}

/// The calendar year of a Unix-ms time (UTC).
pub fn year_of_ms(ms: i64) -> i32 {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let year = yoe + era * 400 + i64::from(mp >= 10);
    i32::try_from(year).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiff_block() -> Vec<u8> {
        // Little endian, IFD0 with make, orientation and the EXIF IFD pointer.
        let mut t = b"II*\0".to_vec();
        t.extend(8u32.to_le_bytes());
        let ifd0_entries = 3u16;
        t.extend(ifd0_entries.to_le_bytes());
        let after = 8 + 2 + 3 * 12 + 4;
        // make: "Acme\0" (5 bytes, offset)
        t.extend(0x010Fu16.to_le_bytes());
        t.extend(2u16.to_le_bytes());
        t.extend(5u32.to_le_bytes());
        t.extend((after as u32).to_le_bytes());
        // orientation 6
        t.extend(0x0112u16.to_le_bytes());
        t.extend(3u16.to_le_bytes());
        t.extend(1u32.to_le_bytes());
        t.extend([6, 0, 0, 0]);
        // exif ifd pointer
        t.extend(0x8769u16.to_le_bytes());
        t.extend(4u16.to_le_bytes());
        t.extend(1u32.to_le_bytes());
        t.extend(((after + 5) as u32).to_le_bytes());
        t.extend(0u32.to_le_bytes());
        t.extend(b"Acme\0");
        // exif ifd: date taken (20 bytes, offset), width, height
        t.extend(3u16.to_le_bytes());
        let date_at = after + 5 + 2 + 3 * 12 + 4;
        t.extend(0x9003u16.to_le_bytes());
        t.extend(2u16.to_le_bytes());
        t.extend(20u32.to_le_bytes());
        t.extend((date_at as u32).to_le_bytes());
        t.extend(0xA002u16.to_le_bytes());
        t.extend(4u16.to_le_bytes());
        t.extend(1u32.to_le_bytes());
        t.extend(4000u32.to_le_bytes());
        t.extend(0xA003u16.to_le_bytes());
        t.extend(3u16.to_le_bytes());
        t.extend(1u32.to_le_bytes());
        t.extend([0xB8, 0x0B, 0, 0]);
        t.extend(0u32.to_le_bytes());
        t.extend(b"2021:06:05 14:30:00\0");
        t
    }

    fn jpeg_with(t: &[u8]) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE1];
        j.extend(((t.len() + 8) as u16).to_be_bytes());
        j.extend(b"Exif\0\0");
        j.extend(t);
        // SOF0: 8 bit, 3000 high, 4000 wide
        j.extend([0xFF, 0xC0, 0, 11, 8, 0x0B, 0xB8, 0x0F, 0xA0, 1, 1, 0x11, 0]);
        j
    }

    #[test]
    fn jpeg_exif_is_read() {
        let p = parse_photo(&jpeg_with(&tiff_block())).unwrap();
        assert_eq!(p.make.as_deref(), Some("Acme"));
        assert_eq!(p.orientation, Some(6));
        assert_eq!(p.width, Some(4000));
        assert_eq!(p.height, Some(3000));
        assert_eq!(p.taken_ms, Some(1_622_903_400_000));
    }

    #[test]
    fn jpeg_without_exif_gives_the_frame_size() {
        let j = [
            0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 0, 20, 0, 30, 1, 1, 0x11, 0,
        ];
        let p = parse_photo(&j).unwrap();
        assert_eq!((p.width, p.height, p.taken_ms), (Some(30), Some(20), None));
    }

    #[test]
    fn png_gif_and_junk() {
        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        let p = parse_photo(&png).unwrap();
        assert_eq!((p.width, p.height), (Some(640), Some(480)));
        let gif = b"GIF89a\x10\x00\x20\x00";
        let g = parse_photo(gif).unwrap();
        assert_eq!((g.width, g.height), (Some(16), Some(32)));
        assert!(parse_photo(b"hello world, not an image").is_none());
    }

    #[test]
    fn damaged_headers_never_panic() {
        let full = jpeg_with(&tiff_block());
        for n in 0..full.len() {
            let _ = parse_photo(&full[..n]);
        }
        let _ = parse_photo(&[0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF]);
    }

    #[test]
    fn lens_numbers_and_gps_are_read() {
        // Big endian TIFF: IFD0 -> GPS IFD (N 48 30 0, E 11 15 0) and EXIF IFD (f/2, 1/100 s, ISO 200).
        let mut t = b"MM\0*".to_vec();
        t.extend(8u32.to_be_bytes());
        t.extend(2u16.to_be_bytes());
        for (tag, off) in [(0x8769u16, 38u32), (0x8825u16, 88u32)] {
            t.extend(tag.to_be_bytes());
            t.extend(4u16.to_be_bytes());
            t.extend(1u32.to_be_bytes());
            t.extend(off.to_be_bytes());
        }
        t.extend(0u32.to_be_bytes());
        assert_eq!(t.len(), 38);
        // EXIF IFD at 38: 3 entries (2 + 36 + 4 = 42 bytes) -> data from 80.
        t.extend(3u16.to_be_bytes());
        t.extend(0x829Au16.to_be_bytes());
        t.extend(5u16.to_be_bytes());
        t.extend(1u32.to_be_bytes());
        t.extend(80u32.to_be_bytes());
        t.extend(0x829Du16.to_be_bytes());
        t.extend(5u16.to_be_bytes());
        t.extend(1u32.to_be_bytes());
        t.extend(88u32.to_be_bytes());
        t.extend(0x8827u16.to_be_bytes());
        t.extend(3u16.to_be_bytes());
        t.extend(1u32.to_be_bytes());
        t.extend([0, 200, 0, 0]);
        t.extend(0u32.to_be_bytes());
        assert_eq!(t.len(), 80);
        t.extend(1u32.to_be_bytes());
        t.extend(100u32.to_be_bytes());
        // f-number at 88 (shared with the GPS pointer value below: GPS IFD goes after).
        t.extend(2u32.to_be_bytes());
        t.extend(1u32.to_be_bytes());
        assert_eq!(t.len(), 96);
        // GPS IFD at 88 would overlap; the pointer above says 88, so build GPS at 96 instead.
        let gps_at = 96u32;
        // Patch the GPS pointer (second IFD0 entry value at offset 8+2+12+8 = 30).
        t[30..34].copy_from_slice(&gps_at.to_be_bytes());
        // GPS IFD: 4 entries (2 + 48 + 4 = 54) -> data from 150.
        t.extend(4u16.to_be_bytes());
        for (tag, ty, count, val) in [
            (1u16, 2u16, 2u32, [b'N', 0, 0, 0]),
            (2, 5, 3, 150u32.to_be_bytes()),
            (3, 2, 2, [b'E', 0, 0, 0]),
            (4, 5, 3, 174u32.to_be_bytes()),
        ] {
            t.extend(tag.to_be_bytes());
            t.extend(ty.to_be_bytes());
            t.extend(count.to_be_bytes());
            t.extend(val);
        }
        t.extend(0u32.to_be_bytes());
        assert_eq!(t.len(), 150);
        for (n, d) in [(48u32, 1u32), (30, 1), (0, 1), (11, 1), (15, 1), (0, 1)] {
            t.extend(n.to_be_bytes());
            t.extend(d.to_be_bytes());
        }
        let p = parse_photo(&jpeg_with(&t)).unwrap();
        assert_eq!(p.exposure_time, Some(0.01));
        assert_eq!(p.aperture, Some(2.0));
        assert_eq!(p.iso, Some(200));
        assert_eq!(p.latitude, Some(48.5));
        assert_eq!(p.longitude, Some(11.25));
    }

    #[test]
    fn dates() {
        assert_eq!(year_of_ms(1_622_903_400_000), 2021);
        assert_eq!(year_of_ms(0), 1970);
        assert_eq!(year_of_ms(951_782_400_000), 2000);
        assert_eq!(parse_date("1970:01:01 00:00:01"), Some(1000));
        assert_eq!(parse_date("0000:00:00 00:00:00"), None);
    }
}
