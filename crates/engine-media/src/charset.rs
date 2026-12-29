//! Charset repair for tags. ffmpeg reads an ID3v2.3 text frame (and many old tags) marked
//! "Latin-1" by turning every byte into the char of the same number, whatever the tagger really
//! wrote (CP1251, Shift-JIS, GBK, UTF-8 ...). The result looks like `Êèíî`. The bytes are still
//! all there: put every char back to its byte, let a detector name the encoding from all fields of
//! one file together, and decode again. Pure; when the detector is unsure nothing changes.

use chardetng::EncodingDetector;
use encoding_rs::{Encoding, WINDOWS_1252};

/// A string that could be mojibake: it has non-ASCII chars and all of them lie in
/// U+0080..=U+00FF (one char per original byte). Text with a real letter outside that range was
/// decoded properly and is never touched.
fn eligible(s: &str) -> bool {
    let mut high = false;
    for c in s.chars() {
        if u32::from(c) > 0xFF {
            return false;
        }
        high |= u32::from(c) >= 0x80;
    }
    high
}

fn to_bytes(s: &str) -> Vec<u8> {
    s.chars().map(|c| u32::from(c) as u8).collect()
}

/// Repairs the fields of one file together. Evidence from all of them decides the encoding (a
/// short title alone is too little), then each eligible field is decoded with it. A field that does
/// not decode cleanly stays as it was. Text that ffprobe already replaced bytes in (U+FFFD) has
/// lost them and cannot be repaired.
pub fn repair_fields(fields: &mut [&mut String]) {
    let todo: Vec<(usize, Vec<u8>)> = fields
        .iter()
        .enumerate()
        .filter(|(_, f)| eligible(f))
        .map(|(i, f)| (i, to_bytes(f)))
        .collect();
    if todo.is_empty() {
        return;
    }
    let mut det = EncodingDetector::new();
    for (_, b) in &todo {
        det.feed(b, false);
        det.feed(b" ", false);
    }
    det.feed(b"", true);
    let (enc, confident): (&'static Encoding, bool) = det.guess_assess(None, true);
    // Windows-1252 is what Latin-1 text already is: nothing to repair.
    if !confident || enc == WINDOWS_1252 {
        return;
    }
    for (i, bytes) in todo {
        if let Some(text) = enc.decode_without_bom_handling_and_without_replacement(&bytes) {
            *fields[i] = text.into_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What ffmpeg shows for text written in `enc` under a Latin-1 label.
    fn as_latin1(enc: &'static Encoding, s: &str) -> String {
        let (bytes, _, bad) = enc.encode(s);
        assert!(!bad);
        bytes.iter().map(|&b| char::from(b)).collect()
    }

    fn repaired(fields: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = fields.iter().map(|s| (*s).to_owned()).collect();
        let mut refs: Vec<&mut String> = v.iter_mut().collect();
        repair_fields(&mut refs);
        v
    }

    #[test]
    fn cp1251_is_repaired() {
        let enc = encoding_rs::WINDOWS_1251;
        let got = repaired(&[
            &as_latin1(enc, "Кино"),
            &as_latin1(enc, "Группа крови"),
            &as_latin1(enc, "Мама, мы все сошли с ума"),
        ]);
        assert_eq!(got, ["Кино", "Группа крови", "Мама, мы все сошли с ума"]);
    }

    #[test]
    fn shift_jis_is_repaired() {
        let enc = encoding_rs::SHIFT_JIS;
        let got = repaired(&[
            &as_latin1(enc, "宇多田ヒカル"),
            &as_latin1(enc, "First Love"),
            &as_latin1(enc, "初恋"),
        ]);
        assert_eq!(got, ["宇多田ヒカル", "First Love", "初恋"]);
    }

    #[test]
    fn double_encoded_utf8_is_repaired() {
        let got = repaired(&[&as_latin1(encoding_rs::UTF_8, "Кино"), "plain"]);
        assert_eq!(got, ["Кино", "plain"]);
    }

    #[test]
    fn correct_latin_text_stays() {
        for s in [
            "Mötley Crüe",
            "Björk",
            "Sigur Rós",
            "Beyoncé",
            "Café Tacvba",
            "Zoë Keating",
            "Motörhead",
            "Ænima",
        ] {
            assert_eq!(repaired(&[s]), [s], "{s}");
        }
        assert_eq!(
            repaired(&["Mötley Crüe", "Dr. Feelgood", "Girls, Girls, Girls"]),
            ["Mötley Crüe", "Dr. Feelgood", "Girls, Girls, Girls"]
        );
    }

    #[test]
    fn real_unicode_and_ascii_stay() {
        assert_eq!(
            repaired(&["Кино", "Beatles", "宇多田ヒカル", "Ça ira / 日本"]),
            ["Кино", "Beatles", "宇多田ヒカル", "Ça ira / 日本"]
        );
    }

    #[test]
    fn replacement_char_is_left_alone() {
        assert_eq!(repaired(&["M\u{FFFD}tley"]), ["M\u{FFFD}tley"]);
    }
}
