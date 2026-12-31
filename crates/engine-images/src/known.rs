//! What the cache keys need of every original that has a copy, by path and tag of the picture. It
//! lives in one small file of the cache folder, so a restart knows it too.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const FILE: &str = "originals.tsv";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Facts {
    pub mtime_ns: u128,
    pub w: u32,
    pub h: u32,
    /// `None`: nobody asked yet.
    pub alpha: Option<bool>,
}

type Id = [u8; 16];

fn id_of(path: &Path, tag: &str) -> Id {
    let mut h = blake3::Hasher::new();
    h.update(path.as_os_str().as_encoded_bytes());
    h.update(&[0]);
    h.update(tag.as_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&h.finalize().as_bytes()[..16]);
    id
}

fn line(id: &Id, f: &Facts) -> String {
    let alpha = match f.alpha {
        Some(true) => "1",
        Some(false) => "0",
        None => "-",
    };
    let id = u128::from_be_bytes(*id);
    format!("{id:032x}\t{}\t{}\t{}\t{alpha}\n", f.mtime_ns, f.w, f.h)
}

/// `None` for a line that was cut off while it was written.
fn parse(line: &str) -> Option<(Id, Facts)> {
    let mut p = line.split('\t');
    let id = p.next().filter(|t| t.len() == 32)?;
    let id = u128::from_str_radix(id, 16).ok()?.to_be_bytes();
    let facts = Facts {
        mtime_ns: p.next()?.parse().ok()?,
        w: p.next()?.parse().ok()?,
        h: p.next()?.parse().ok()?,
        alpha: match p.next()? {
            "1" => Some(true),
            "0" => Some(false),
            "-" => None,
            _ => return None,
        },
    };
    p.next().is_none().then_some((id, facts))
}

pub(crate) struct Known {
    file: PathBuf,
    /// Read on first use.
    all: Mutex<Option<HashMap<Id, Facts>>>,
}

impl Known {
    pub fn new(cache_dir: &Path) -> Self {
        Known {
            file: cache_dir.join(FILE),
            all: Mutex::new(None),
        }
    }

    pub fn get(&self, path: &Path, tag: &str) -> Option<Facts> {
        if tag.is_empty() {
            return None;
        }
        let mut all = self.lock();
        let all = all.get_or_insert_with(|| self.load());
        all.get(&id_of(path, tag)).copied()
    }

    pub fn put(&self, path: &Path, tag: &str, mut facts: Facts) {
        if tag.is_empty() {
            return;
        }
        let id = id_of(path, tag);
        let mut all = self.lock();
        let all = all.get_or_insert_with(|| self.load());
        if let Some(old) = all.get(&id) {
            if old.mtime_ns == facts.mtime_ns {
                facts.alpha = facts.alpha.or(old.alpha);
            }
            if *old == facts {
                return;
            }
        }
        all.insert(id, facts);
        // Not written: after a restart the original is looked at once more, nothing else.
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
            .and_then(|mut f| f.write_all(line(&id, &facts).as_bytes()));
    }

    fn lock(&self) -> MutexGuard<'_, Option<HashMap<Id, Facts>>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The last line of a picture counts. A file that is mostly outdated lines is written anew.
    fn load(&self) -> HashMap<Id, Facts> {
        let Ok(text) = fs::read(&self.file) else {
            return HashMap::new();
        };
        let text = String::from_utf8_lossy(&text);
        let all: HashMap<Id, Facts> = text.lines().filter_map(parse).collect();
        // The next line must not grow onto a cut one.
        if text.lines().count() > 2 * all.len() || !text.ends_with('\n') {
            let tmp = self.file.with_extension("tmp");
            let whole: String = all.iter().map(|(id, f)| line(id, f)).collect();
            let _ = fs::write(&tmp, whole).and_then(|()| fs::rename(&tmp, &self.file));
        }
        all
    }
}
