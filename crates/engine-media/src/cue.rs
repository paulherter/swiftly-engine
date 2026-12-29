//! Cue sheet parser: one audio file plus a `.cue` is an album of N tracks. Reads `PERFORMER`,
//! `TITLE`, `FILE`, `TRACK`, `INDEX 01` and `REM DATE`; everything else is ignored. Pure: bytes
//! in, structure out, never panics, never reads a file.
//!
//! Encodings: a UTF-8 or UTF-16 BOM decides; else valid UTF-8 is read as UTF-8; else every byte is
//! a Latin-1 character (the usual old ripper output).

/// Frames per second of a CD: cue times are `MM:SS:FF`.
const FRAMES: u64 = 75;
/// A cue sheet is a few KB; anything larger is not one.
pub const MAX_CUE_BYTES: usize = 1 << 20;
/// Tracks one sheet may hold (a CD has 99).
const MAX_TRACKS: usize = 200;

/// One `TRACK` of a sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    pub number: u32,
    pub title: Option<String>,
    pub performer: Option<String>,
    /// `INDEX 01` in ms from the start of its file.
    pub start_ms: i64,
}

/// One `FILE` with the tracks that follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueFile {
    pub name: String,
    pub tracks: Vec<CueTrack>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cue {
    /// `PERFORMER` before the first `TRACK`: the album artist.
    pub performer: Option<String>,
    /// `TITLE` before the first `TRACK`: the album.
    pub title: Option<String>,
    /// `REM DATE` (a year).
    pub year: Option<u16>,
    pub files: Vec<CueFile>,
}

/// One track cut out of a file: where it starts and how long it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSlice {
    pub number: u32,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub offset_ms: i64,
    /// `None` only for the last track of a file whose length is unknown.
    pub duration_ms: Option<i64>,
}

/// Text of a cue sheet: BOM first, then UTF-8, else Latin-1.
pub fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], le: bool| {
        let (pairs, _) = rest.as_chunks::<2>();
        let units: Vec<u16> = pairs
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
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|b| char::from(*b)).collect(),
    }
}

/// Splits `KEYWORD rest` and unquotes `rest` (`"a b"`) when it starts with a quote.
fn word(line: &str) -> (String, &str) {
    let line = line.trim();
    match line.split_once(char::is_whitespace) {
        Some((k, rest)) => (k.to_ascii_uppercase(), rest.trim()),
        None => (line.to_ascii_uppercase(), ""),
    }
}

/// The first argument of `rest`: quoted (up to the closing quote) or up to the next space.
fn arg(rest: &str) -> (String, &str) {
    let rest = rest.trim_start();
    if let Some(q) = rest.strip_prefix('"') {
        return match q.find('"') {
            Some(end) => (q[..end].to_owned(), &q[end + 1..]),
            None => (q.to_owned(), ""),
        };
    }
    match rest.split_once(char::is_whitespace) {
        Some((a, r)) => (a.to_owned(), r),
        None => (rest.to_owned(), ""),
    }
}

/// `MM:SS:FF` to ms; `None` for anything else.
pub fn parse_time(t: &str) -> Option<i64> {
    let mut it = t.trim().split(':');
    let (m, s, f) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    let (m, s, f): (u64, u64, u64) = (m.parse().ok()?, s.parse().ok()?, f.parse().ok()?);
    if s >= 60 || f >= FRAMES || m > 99_999 {
        return None;
    }
    i64::try_from((m * 60 + s) * 1000 + f * 1000 / FRAMES).ok()
}

fn clean(s: String) -> Option<String> {
    let s = s.trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// The track being read: number, title, performer, `INDEX 01`.
type Open = (u32, Option<String>, Option<String>, Option<i64>);

/// Parses a sheet. Tracks without an `INDEX 01` are dropped (nothing to cut at).
pub fn parse(bytes: &[u8]) -> Cue {
    let text = decode(&bytes[..bytes.len().min(MAX_CUE_BYTES)]);
    let mut cue = Cue::default();
    let mut open: Option<Open> = None;
    fn close(cue: &mut Cue, open: &mut Option<Open>) {
        if let Some((number, title, performer, Some(start_ms))) = open.take()
            && let Some(f) = cue.files.last_mut()
            && f.tracks.len() < MAX_TRACKS
        {
            f.tracks.push(CueTrack {
                number,
                title,
                performer,
                start_ms,
            });
        }
    }
    for raw in text.lines() {
        let line = raw.trim_start_matches('\u{feff}');
        let (key, rest) = word(line);
        match key.as_str() {
            "FILE" => {
                close(&mut cue, &mut open);
                let (name, _) = arg(rest);
                cue.files.push(CueFile {
                    name,
                    tracks: Vec::new(),
                });
            }
            "TRACK" => {
                close(&mut cue, &mut open);
                let (n, _) = arg(rest);
                let number = n.parse().unwrap_or(0);
                open = Some((number, None, None, None));
            }
            "TITLE" => {
                let v = clean(arg(rest).0);
                match open.as_mut() {
                    Some(t) => t.1 = v,
                    None => cue.title = v,
                }
            }
            "PERFORMER" => {
                let v = clean(arg(rest).0);
                match open.as_mut() {
                    Some(t) => t.2 = v,
                    None => cue.performer = v,
                }
            }
            "INDEX" => {
                let (n, r) = arg(rest);
                if n == "01"
                    && let Some(t) = open.as_mut()
                {
                    t.3 = parse_time(&arg(r).0);
                }
            }
            "REM" => {
                let (k, r) = arg(rest);
                if k.eq_ignore_ascii_case("DATE") {
                    let y: String = arg(r).0.chars().take(4).collect();
                    cue.year = y.parse().ok().filter(|y| (1000..=2999).contains(y));
                }
            }
            _ => {}
        }
    }
    close(&mut cue, &mut open);
    cue
}

impl Cue {
    /// The tracks of the sheet's file that `audio_name` is (compared by file stem, any case: sheets
    /// often name `.wav` for a `.flac`), cut into slices. `total_ms` is the length of the audio
    /// file (it ends the last track). A sheet with one `FILE` is taken for the file whose stem
    /// the sheet's own stem (`sheet_stem`) names. `None` when the sheet does not describe it or
    /// holds fewer than two tracks (one track is just the file).
    pub fn slices_for(
        &self,
        audio_name: &str,
        sheet_stem: &str,
        total_ms: Option<i64>,
    ) -> Option<Vec<CueSlice>> {
        let stem = |n: &str| {
            let base = n.rsplit(['/', '\\']).next().unwrap_or(n);
            base.rsplit_once('.')
                .map_or(base, |(s, _)| s)
                .to_lowercase()
        };
        let want = stem(audio_name);
        let file = self
            .files
            .iter()
            .find(|f| stem(&f.name) == want)
            .or_else(|| {
                (self.files.len() == 1 && sheet_stem.to_lowercase() == want).then(|| &self.files[0])
            })?;
        let mut tracks: Vec<&CueTrack> = file.tracks.iter().collect();
        tracks.sort_by_key(|t| (t.start_ms, t.number));
        if tracks.len() < 2 {
            return None;
        }
        let mut out = Vec::with_capacity(tracks.len());
        for (i, t) in tracks.iter().enumerate() {
            let end = tracks.get(i + 1).map(|n| n.start_ms).or(total_ms);
            let duration_ms = end.map(|e| e - t.start_ms).filter(|d| *d > 0);
            if end.is_some() && duration_ms.is_none() {
                return None; // times out of order or past the end of the file: not this file
            }
            out.push(CueSlice {
                number: if t.number == 0 {
                    u32::try_from(i + 1).unwrap_or(u32::MAX)
                } else {
                    t.number
                },
                title: t.title.clone(),
                performer: t.performer.clone(),
                offset_ms: t.start_ms,
                duration_ms,
            });
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = "REM DATE 1999\r\nPERFORMER \"The Band\"\r\nTITLE \"Live\"\r\nFILE \"live.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"One\"\r\n    PERFORMER \"Guest\"\r\n    INDEX 01 00:00:00\r\n  TRACK 02 AUDIO\r\n    TITLE \"Two\"\r\n    INDEX 00 03:58:50\r\n    INDEX 01 04:00:37\r\n  TRACK 03 AUDIO\r\n    TITLE \"Three\"\r\n    INDEX 01 10:00:00\r\n";

    #[test]
    fn reads_the_fields() {
        let c = parse(SHEET.as_bytes());
        assert_eq!(c.performer.as_deref(), Some("The Band"));
        assert_eq!(c.title.as_deref(), Some("Live"));
        assert_eq!(c.year, Some(1999));
        assert_eq!(c.files.len(), 1);
        let t = &c.files[0].tracks;
        assert_eq!(t.len(), 3);
        assert_eq!(t[1].title.as_deref(), Some("Two"));
        // 4 min + 37 frames (= 493 ms) after INDEX 00 is ignored.
        assert_eq!(t[1].start_ms, 240_000 + 493);
        assert_eq!(t[0].performer.as_deref(), Some("Guest"));
    }

    #[test]
    fn slices_end_at_the_next_track_and_the_file() {
        let c = parse(SHEET.as_bytes());
        let s = c
            .slices_for("Live.FLAC", "live", Some(900_000))
            .expect("matches by stem");
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].duration_ms, Some(240_493));
        assert_eq!(s[1].offset_ms, 240_493);
        assert_eq!(s[2].duration_ms, Some(300_000));
        // Unknown length: the last track stays open.
        let s = c.slices_for("live.flac", "x", None).unwrap();
        assert_eq!(s[2].duration_ms, None);
        // Another file is not described by this sheet.
        assert!(c.slices_for("other.flac", "other", Some(1)).is_none());
        // A track that starts after the end of the file: not this file.
        assert!(c.slices_for("live.flac", "live", Some(500_000)).is_none());
    }

    #[test]
    fn single_file_sheet_matches_by_its_own_name() {
        let sheet = "FILE \"CDImage.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 01:00:00\n";
        let c = parse(sheet.as_bytes());
        assert!(c.slices_for("album.flac", "album", Some(200_000)).is_some());
        assert!(c.slices_for("album.flac", "other", Some(200_000)).is_none());
    }

    #[test]
    fn decodes_bom_utf8_latin1_and_utf16() {
        let mut b = vec![0xEF, 0xBB, 0xBF];
        b.extend_from_slice("TITLE \"Café\"\nTRACK 01 AUDIO\n".as_bytes());
        assert!(decode(&b).contains("Café"));
        // Latin-1: 0xE9 is not valid UTF-8.
        let l1 = b"TITLE \"Caf\xe9\"\n";
        assert_eq!(parse(l1).title.as_deref(), Some("Café"));
        // UTF-8 without BOM.
        assert_eq!(
            parse("TITLE \"Мир\"\n".as_bytes()).title.as_deref(),
            Some("Мир")
        );
        // UTF-16 LE with BOM.
        let mut u = vec![0xFF, 0xFE];
        for c in "TITLE \"Ö\"\n".encode_utf16() {
            u.extend_from_slice(&c.to_le_bytes());
        }
        assert_eq!(parse(&u).title.as_deref(), Some("Ö"));
    }

    #[test]
    fn junk_never_panics() {
        for s in [
            "",
            "TRACK",
            "INDEX 01",
            "FILE",
            "FILE \"unterminated",
            "TRACK 01 AUDIO\nINDEX 01 99:99:99\n",
            "FILE \"a\" WAVE\nTRACK x\nINDEX 01 1:2\n",
        ] {
            let c = parse(s.as_bytes());
            assert!(c.files.iter().all(|f| f.tracks.len() < 2));
        }
        assert_eq!(parse_time("00:00:74"), Some(986));
        assert_eq!(parse_time("00:00:75"), None);
        assert_eq!(parse_time("00:60:00"), None);
    }
}
