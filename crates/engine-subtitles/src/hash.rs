//! The OpenSubtitles file hash: the file size plus the 64-bit little-endian words of the first
//! and the last 64 KiB, wrapping, as 16 hex digits. Files under 128 KiB have none.

use std::io::{Read, Seek, SeekFrom};

const CHUNK: u64 = 64 * 1024;

pub fn moviehash(file: &mut (impl Read + Seek)) -> std::io::Result<Option<String>> {
    let size = file.seek(SeekFrom::End(0))?;
    if size < CHUNK * 2 {
        return Ok(None);
    }
    let mut sum = size;
    let mut buf = vec![0u8; CHUNK as usize];
    for start in [0, size - CHUNK] {
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf)?;
        let (words, _) = buf.as_chunks::<8>();
        for w in words {
            sum = sum.wrapping_add(u64::from_le_bytes(*w));
        }
    }
    Ok(Some(format!("{sum:016x}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn small_files_have_no_hash_and_the_sum_is_stable() {
        assert_eq!(moviehash(&mut Cursor::new(vec![1u8; 1000])).unwrap(), None);
        // All zero bytes: the hash is just the size.
        let size = 200_000u64;
        let h = moviehash(&mut Cursor::new(vec![0u8; size as usize])).unwrap();
        assert_eq!(h, Some(format!("{size:016x}")));
        // One word of value 1 in the first chunk adds 1.
        let mut v = vec![0u8; size as usize];
        v[0] = 1;
        let h = moviehash(&mut Cursor::new(v)).unwrap();
        assert_eq!(h, Some(format!("{:016x}", size + 1)));
    }

    /// The reference value of the OpenSubtitles documentation (`breakdance.avi`, 12909756 bytes)
    /// needs the real file; this checks the wrapping instead.
    #[test]
    fn the_sum_wraps() {
        let size = 131_072usize;
        let v = vec![0xffu8; size];
        let h = moviehash(&mut Cursor::new(v)).unwrap().unwrap();
        // 16384 words of u64::MAX plus the size, wrapping.
        let expect = (size as u64).wrapping_add(u64::MAX.wrapping_mul(16384));
        assert_eq!(h, format!("{expect:016x}"));
    }
}
