//! `.m3u` / `.m3u8` playlist files: the entry lines, in order. Pure over bytes, never panics, every
//! size capped. Comment and extended lines (`#EXTM3U`, `#EXTINF`) are dropped; a path is returned
//! as written (the caller resolves it against the list's folder).

/// The largest list file read.
pub const MAX_M3U_BYTES: usize = 4 * 1024 * 1024;
/// The most entries kept.
pub const MAX_M3U_ENTRIES: usize = 100_000;

/// The entry paths of a list file. UTF-8 (with or without a BOM); a file that is not valid UTF-8
/// (old `.m3u` lists) is read as Latin-1, byte for char. `file://` prefixes and backslashes are
/// turned into plain `/` paths; URLs of other schemes are skipped (nothing to find in the tree).
pub fn parse(bytes: &[u8]) -> Vec<String> {
    let bytes = &bytes[..bytes.len().min(MAX_M3U_BYTES)];
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let text: String = match std::str::from_utf8(bytes) {
        Ok(t) => t.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let path = match line.strip_prefix("file://") {
            Some(p) => p,
            None if line.contains("://") => continue,
            None => line,
        };
        out.push(path.replace('\\', "/"));
        if out.len() >= MAX_M3U_ENTRIES {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_in_order_without_comments() {
        let m = b"#EXTM3U\n#EXTINF:123,A - B\nA/one.flac\n\r\n  B\\two.mp3  \n# note\nhttp://x/y.mp3\nfile:///m/c.ogg\n";
        assert_eq!(parse(m), ["A/one.flac", "B/two.mp3", "/m/c.ogg"]);
    }

    #[test]
    fn bom_and_latin1() {
        assert_eq!(parse(b"\xEF\xBB\xBFa.mp3\n"), ["a.mp3"]);
        assert_eq!(parse(b"Caf\xE9.mp3\n"), ["Caf\u{e9}.mp3"]);
    }

    #[test]
    fn caps_hold() {
        let big = "a.mp3\n".repeat(MAX_M3U_ENTRIES + 10);
        assert_eq!(parse(big.as_bytes()).len(), MAX_M3U_ENTRIES);
        assert!(parse(&[]).is_empty());
    }
}
