//! Answers from outside that are kept: a young one is good as it is, an older one stands while a newer
//! one is fetched, and after a month it is forgotten. With a folder they are there after a restart too.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// So long the last good answer stands.
pub(crate) const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);
/// A renewal that brought nothing is not tried again before this.
const PAUSE: Duration = Duration::from_secs(60);
const MOST: usize = 512;
pub(crate) const FILES_MAX: usize = 3000;

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Serialize, Deserialize)]
struct Kept<V> {
    /// Unix seconds.
    at: u64,
    data: V,
}

pub(crate) struct Stock<V> {
    dir: Option<PathBuf>,
    young: Duration,
    kept: Mutex<HashMap<String, Kept<V>>>,
    renewed: Mutex<HashMap<String, u64>>,
}

fn lock<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<V: Clone + Serialize + DeserializeOwned + Send + 'static> Stock<V> {
    /// Only in memory: for what nobody should find written down, such as the words of a search.
    pub(crate) fn new(young: Duration) -> Self {
        Stock {
            dir: None,
            young,
            kept: Mutex::default(),
            renewed: Mutex::default(),
        }
    }

    pub(crate) fn within(young: Duration, dir: PathBuf) -> Self {
        Stock {
            dir: Some(dir),
            ..Stock::new(young)
        }
    }

    fn judged(&self, k: Kept<V>) -> Option<(V, bool)> {
        let age = Duration::from_secs(unix_now().saturating_sub(k.at));
        (age < KEEP).then_some((k.data, age < self.young))
    }

    /// What is in memory, and whether it is young.
    pub(crate) fn held(&self, key: &str) -> Option<(V, bool)> {
        let k = lock(&self.kept).get(key).cloned()?;
        self.judged(k)
    }

    pub(crate) async fn get(&self, key: &str) -> Option<(V, bool)> {
        if let Some(k) = self.held(key) {
            return Some(k);
        }
        let path = self.dir.as_ref()?.join(format!("{key}.json"));
        let read = move || serde_json::from_slice(&std::fs::read(path).ok()?).ok();
        let k: Kept<V> = tokio::task::spawn_blocking(read).await.ok()??;
        self.hold(key, k.clone());
        self.judged(k)
    }

    fn hold(&self, key: &str, k: Kept<V>) {
        let mut m = lock(&self.kept);
        if m.len() >= MOST && !m.contains_key(key) {
            let mut ages: Vec<u64> = m.values().map(|k| k.at).collect();
            ages.sort_unstable();
            let old = ages[ages.len() / 4];
            m.retain(|_, k| k.at > old);
        }
        m.insert(key.to_owned(), k);
    }

    pub(crate) async fn put(&self, key: &str, data: &V) {
        let k = Kept {
            at: unix_now(),
            data: data.clone(),
        };
        if let (Some(dir), Ok(bytes)) = (self.dir.clone(), serde_json::to_vec(&k)) {
            let key = key.to_owned();
            let write = move || store(&dir, &key, &bytes, FILES_MAX);
            let _ = tokio::task::spawn_blocking(write).await;
        }
        self.hold(key, k);
    }

    /// Whether whoever found an old answer should fetch a new one: one at a time, and not at every look.
    pub(crate) fn may_renew(&self, key: &str) -> bool {
        let now = unix_now();
        let mut r = lock(&self.renewed);
        r.retain(|_, at| now.saturating_sub(*at) < PAUSE.as_secs());
        if r.contains_key(key) {
            return false;
        }
        r.insert(key.to_owned(), now);
        true
    }
}

/// Writes one answer and keeps the folder at `most` files, the oldest go first. Counting a large folder takes longer than
/// writing, so only now and then somebody does.
pub(crate) fn store(dir: &Path, key: &str, bytes: &[u8], most: usize) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{key}.tmp"));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{key}.json")));
    }
    let _ = std::fs::remove_file(&tmp);
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    if !WRITTEN.fetch_add(1, Ordering::Relaxed).is_multiple_of(50) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .filter_map(|e| {
            let e = e.ok()?;
            let at = e.metadata().ok()?.modified().ok()?;
            Some((at, e.path())).filter(|f| f.1.extension().is_some_and(|x| x == "json"))
        })
        .collect();
    if files.len() > most {
        files.sort();
        for (_, p) in &files[..files.len() - most * 9 / 10] {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_is_young_then_old_then_gone_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let on = || Stock::<u32>::within(Duration::from_secs(60), dir.path().to_path_buf());
        on().put("a", &7).await;
        assert_eq!(on().get("a").await, Some((7, true)));
        for (age, want) in [(3600, Some((7, false))), (31 * 24 * 3600, None)] {
            let old = Kept {
                at: unix_now() - age,
                data: 7_u32,
            };
            std::fs::write(dir.path().join("a.json"), serde_json::to_vec(&old).unwrap()).unwrap();
            assert_eq!(on().get("a").await, want);
        }
        let s = Stock::<u32>::new(Duration::ZERO);
        s.put("words", &1).await;
        assert_eq!(s.held("words"), Some((1, false)));
        assert!(s.may_renew("words") && !s.may_renew("words"));
    }

    #[tokio::test]
    async fn a_full_memory_forgets_the_oldest() {
        let s = Stock::<u32>::new(Duration::from_secs(60));
        for n in 0..MOST as u64 {
            s.hold(
                &n.to_string(),
                Kept {
                    at: unix_now() - 1000 + n,
                    data: 1,
                },
            );
        }
        s.put("new", &2).await;
        assert!(s.held("0").is_none() && s.held("511").is_some() && s.held("new").is_some());
    }
}
