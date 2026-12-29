//! User avatars: one image file per user under `<config>/avatars/<user-id>.<ext>`.
//! The type comes from the file's magic bytes, never from a name or a Content-Type header.

use std::io::Write;
use std::path::{Path, PathBuf};

use engine_domain::{EngineError, Id, Result};

/// Largest avatar accepted (bytes).
pub const MAX_AVATAR: usize = 5 * 1024 * 1024;
const EXTS: [&str; 3] = ["jpg", "png", "webp"];

/// A stored avatar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avatar {
    pub path: PathBuf,
    pub mime: &'static str,
    pub len: u64,
    pub mtime_ms: i64,
}

impl Avatar {
    /// The cache tag: changes whenever the file is replaced.
    pub fn tag(&self) -> String {
        format!("{:016x}{:016x}", self.mtime_ms, self.len)
    }
}

/// The avatar folder. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AvatarStore {
    dir: PathBuf,
}

/// `Some((extension, mime))` when `b` starts like a JPEG, PNG or WebP file.
pub fn sniff(b: &[u8]) -> Option<(&'static str, &'static str)> {
    if b.len() >= 3 && b[..3] == [0xff, 0xd8, 0xff] {
        Some(("jpg", "image/jpeg"))
    } else if b.len() >= 8 && b[..8] == [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        Some(("png", "image/png"))
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

fn mime_of(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

fn io(e: std::io::Error) -> EngineError {
    EngineError::Io(e.to_string())
}

impl AvatarStore {
    pub fn new(dir: PathBuf) -> Self {
        AvatarStore { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Stores `bytes` (JPEG, PNG or WebP, at most 5 MB) as the user's avatar; replaces an older one.
    pub fn put(&self, user: Id, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_AVATAR {
            return Err(EngineError::invalid(
                "body",
                "the picture is bigger than 5 MB",
            ));
        }
        let Some((ext, _)) = sniff(bytes) else {
            return Err(EngineError::invalid(
                "body",
                "the picture must be a JPEG, PNG or WebP file",
            ));
        };
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        let tmp = self.dir.join(format!(".{user}.tmp"));
        // A new file each time: nothing is written through a link that lies under this name. On the
        // disk before it counts: a restore forgets its copy of the picture afterwards.
        let _ = std::fs::remove_file(&tmp);
        std::fs::File::create_new(&tmp)
            .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
            .map_err(io)?;
        let to = self.dir.join(format!("{user}.{ext}"));
        std::fs::rename(&tmp, &to).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io(e)
        })?;
        let _ = std::fs::File::open(&self.dir).and_then(|d| d.sync_all());
        for other in EXTS.iter().filter(|e| **e != ext) {
            let _ = std::fs::remove_file(self.dir.join(format!("{user}.{other}")));
        }
        Ok(())
    }

    /// The user's avatar, if there is one.
    pub fn get(&self, user: Id) -> Option<Avatar> {
        for ext in EXTS {
            let path = self.dir.join(format!("{user}.{ext}"));
            if let Ok(m) = std::fs::symlink_metadata(&path)
                && m.is_file()
            {
                let mtime_ms = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
                return Some(Avatar {
                    path,
                    mime: mime_of(ext),
                    len: m.len(),
                    mtime_ms,
                });
            }
        }
        None
    }

    pub fn has(&self, user: Id) -> bool {
        self.get(user).is_some()
    }

    /// Removes the avatar. Returns whether one existed.
    pub fn delete(&self, user: Id) -> bool {
        let mut any = false;
        for ext in EXTS {
            any |= std::fs::remove_file(self.dir.join(format!("{user}.{ext}"))).is_ok();
        }
        any
    }
}

/// The picture bytes of an upload: Jellyfin clients send the image base64 encoded, others send
/// the raw file. Raw wins when the body already starts like an image.
pub fn upload_bytes(body: &[u8]) -> Result<Vec<u8>> {
    if sniff(body).is_some() {
        return Ok(body.to_vec());
    }
    let bad = || EngineError::invalid("body", "the picture must be a JPEG, PNG or WebP file");
    let mut out = Vec::with_capacity(body.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in body {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return Err(bad()),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    if out.is_empty() { Err(bad()) } else { Ok(out) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];

    #[test]
    fn put_get_replace_delete() {
        let d = std::env::temp_dir().join(format!("avatar-test-{}", std::process::id()));
        let s = AvatarStore::new(d.clone());
        let u = Id::from_hex("00000000000000000000000000000001").unwrap();
        assert!(s.get(u).is_none());
        s.put(u, &PNG).unwrap();
        assert_eq!(s.get(u).unwrap().mime, "image/png");
        s.put(u, &[0xff, 0xd8, 0xff, 0xe0, 1]).unwrap();
        assert_eq!(s.get(u).unwrap().mime, "image/jpeg");
        assert!(!d.join(format!("{u}.png")).exists());
        assert!(s.put(u, b"GIF89a....").is_err());
        assert!(s.put(u, &vec![0xff; MAX_AVATAR + 1]).is_err());
        assert!(s.delete(u));
        assert!(!s.has(u));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn base64_and_raw_uploads() {
        // "iVBORw0KGgo=" is the PNG signature's first bytes.
        assert_eq!(
            upload_bytes(b"iVBORw0KGgo=\n").unwrap(),
            vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        );
        assert_eq!(upload_bytes(&PNG).unwrap(), PNG.to_vec());
        assert!(upload_bytes(b"<html>").is_err());
        assert!(upload_bytes(b"").is_err());
    }
}
