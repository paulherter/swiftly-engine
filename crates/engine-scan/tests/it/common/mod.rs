#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use engine_domain::{
    HeaderProbe, Id, ItemRow, Library, LibraryKind, LibraryRepo, NewLibrary, ProbeBudget,
    ProbeError, Tier1Info,
};
use engine_scan::{Repos, ScanConfig, Scanner};
use engine_testkit::{FakeEventSink, FakeRepos};

/// A temp folder that removes itself. Only ever deletes what it created under the temp dir.
pub struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(name: &str) -> Tmp {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "engine-scan-test-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        // Resolve /var -> /private/var so paths compare equal to canonical ones.
        Tmp(std::fs::canonicalize(&p).unwrap())
    }

    pub fn file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let tmp = std::env::temp_dir();
        let ok = self.0.components().count() > 3
            && self.0.to_string_lossy().contains("engine-scan-test-")
            && (self.0.starts_with(&tmp)
                || std::fs::canonicalize(&tmp).is_ok_and(|t| self.0.starts_with(t)));
        if ok {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Answers every file with a small valid result, except names containing `broken`.
#[derive(Default)]
pub struct StubProbe {
    pub calls: Mutex<Vec<PathBuf>>,
    /// Music tags by file name.
    pub tags: Mutex<std::collections::HashMap<String, engine_domain::MusicTags>>,
    /// How long a file is, by its name. A minute for all others.
    pub durations: Mutex<std::collections::HashMap<String, i64>>,
}

impl StubProbe {
    pub fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl HeaderProbe for StubProbe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }

    fn probe(&self, path: &Path, _b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        self.calls.lock().unwrap().push(path.to_path_buf());
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().contains("broken"))
        {
            return Err(ProbeError::Corrupt);
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let long = (name.as_ref()).and_then(|n| self.durations.lock().unwrap().get(n).copied());
        let tags = name.and_then(|n| self.tags.lock().unwrap().get(&n).cloned());
        Ok(Tier1Info {
            container: "mkv".into(),
            duration_ms: Some(long.unwrap_or(60_000)),
            bitrate: None,
            streams: Vec::new(),
            tags,
        })
    }
}

pub struct Rig {
    pub repos: FakeRepos,
    pub probe: Arc<StubProbe>,
    pub events: FakeEventSink,
    pub scanner: Arc<Scanner>,
    pub cache: Tmp,
}

pub fn rig() -> Rig {
    let repos = FakeRepos::new();
    let probe = Arc::new(StubProbe::default());
    let events = FakeEventSink::new();
    let cache = Tmp::new("cache");
    let mut cfg = ScanConfig::new(cache.0.clone());
    cfg.walk_threads = 4;
    cfg.probe_threads = 3;
    cfg.stable_interval = std::time::Duration::ZERO;
    let scanner = Arc::new(
        Scanner::new(
            Repos::from_one(Arc::new(repos.clone())),
            Arc::clone(&probe) as Arc<dyn HeaderProbe>,
            cfg,
        )
        .with_events(Arc::new(events.clone())),
    );
    Rig {
        repos,
        probe,
        events,
        scanner,
        cache,
    }
}

pub fn library(r: &Rig, kind: LibraryKind, roots: &[&Path]) -> Library {
    r.repos
        .create(NewLibrary {
            name: format!("{kind:?}"),
            kind,
            roots: roots.iter().map(|p| p.to_path_buf()).collect(),
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap()
}

pub fn items(r: &Rig, kind: engine_domain::ItemKind) -> Vec<ItemRow> {
    r.repos
        .all_items()
        .into_iter()
        .filter(|i| i.kind == kind)
        .collect()
}

pub fn id_of(r: &Rig, title: &str) -> Id {
    r.repos
        .all_items()
        .into_iter()
        .find(|i| i.title == title)
        .map(|i| i.id)
        .unwrap()
}
