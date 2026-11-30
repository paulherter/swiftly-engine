//! The tree hash: FNV-1a 64 over the sorted lines `relative/path\0size\n` of every file below the
//! library roots. Used for the manifest and to prove "same seed, same tree" on the real disk.

use std::io;
use std::path::Path;

/// The library roots the generator writes; everything else in the output folder (manifest,
/// expected results) is not part of the tree.
pub const LIBRARY_ROOTS: [&str; 3] = ["movies", "series", "music"];

#[derive(Debug, Clone)]
pub struct TreeHasher {
    lines: Vec<(String, u64)>,
}

impl Default for TreeHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl TreeHasher {
    pub fn new() -> Self {
        Self { lines: Vec::new() }
    }

    pub fn add(&mut self, rel_path: &str, size: u64) {
        self.lines.push((rel_path.to_owned(), size));
    }

    pub fn finish(mut self) -> String {
        self.lines.sort();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |bytes: &[u8]| {
            for b in bytes {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for (path, size) in &self.lines {
            eat(path.as_bytes());
            eat(&[0]);
            eat(size.to_string().as_bytes());
            eat(b"\n");
        }
        format!("{h:016x}")
    }
}

/// Hash of what is really on disk below `out`'s library roots.
pub fn hash_dir(out: &Path) -> io::Result<String> {
    let mut hasher = TreeHasher::new();
    for root in LIBRARY_ROOTS {
        let dir = out.join(root);
        if dir.is_dir() {
            walk(&dir, root, &mut hasher)?;
        }
    }
    Ok(hasher.finish())
}

fn walk(dir: &Path, rel: &str, hasher: &mut TreeHasher) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel_path = format!("{rel}/{name}");
        let meta = entry.metadata()?;
        if meta.is_dir() {
            walk(&entry.path(), &rel_path, hasher)?;
        } else {
            hasher.add(&rel_path, meta.len());
        }
    }
    Ok(())
}
