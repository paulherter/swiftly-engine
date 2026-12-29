//! AcoustID identification job (D6). One low-priority thread, night window only (the gate's
//! `Permit::Any`), paused while anyone plays. For tracks the scan could not match well it makes a
//! chromaprint fingerprint with ffmpeg (first two minutes, the file is only read), asks AcoustID
//! (at most 3 a second) and stores the answer; good tags are never touched. The admin's key lives
//! sealed in the settings; without it the job does nothing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_api_swiftly::{AcoustAdmin, AcoustStatus};
use engine_core::settings::{Key, Settings};
use engine_db::Store;
use engine_domain::acoustid::{
    AcoustRepo, AcoustRow, AcoustState, AcoustTodo, decide, needs_identification, tags_of_probe,
};
use engine_domain::{DirRepo, EngineError, FileRepo, Id, LibraryRepo, Result};
use engine_meta::acoustid::{AcoustClient, AcoustError};
use engine_requests::crypto::Seal;

use crate::config::Config;
use crate::gate::{Gate, Permit};

pub(crate) const AAD: &[u8] = b"music:acoustid";
const BATCH: u32 = 20;
const IDLE: Duration = Duration::from_secs(30);
/// After a failure that says "try later" (network, rate limit).
const BACKOFF: Duration = Duration::from_secs(300);

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// The admin side: key, status, uncertain list, accept. Shared with the worker.
pub struct AcoustHost {
    store: Store,
    seal: Seal,
    fingerprints_possible: bool,
    problem: Mutex<Option<&'static str>>,
}

impl AcoustHost {
    pub fn new(store: &Store, master: &[u8], ffmpeg: &std::path::Path) -> Arc<Self> {
        Arc::new(AcoustHost {
            store: store.clone(),
            seal: Seal::new(master),
            fingerprints_possible: engine_ffmpeg::segments::has_chromaprint(ffmpeg),
            problem: Mutex::new(None),
        })
    }

    fn settings(&self) -> Settings {
        Settings::new(Arc::new(self.store.clone()))
    }

    /// The key, or `None` (not set, or the master key changed).
    fn key(&self) -> Option<String> {
        let blob = unhex(&self.settings().get_string(Key::AcoustidKeySealed).ok()?)?;
        self.seal.open(&blob, AAD)
    }

    fn set_problem(&self, p: Option<&'static str>) {
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = p;
    }
}

impl AcoustAdmin for AcoustHost {
    fn status(&self) -> Result<AcoustStatus> {
        Ok(AcoustStatus {
            key_set: self.key().is_some(),
            fingerprints_possible: self.fingerprints_possible,
            problem: self
                .problem
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .map(str::to_owned),
            counts: AcoustRepo::counts(&self.store)?,
        })
    }

    fn set_key(&self, key: &str) -> Result<()> {
        self.settings().set_string(
            Key::AcoustidKeySealed,
            &hex(&self.seal.seal(key, AAD)),
            now_ms(),
        )?;
        // A new key may fix what was wrong.
        self.set_problem(None);
        Ok(())
    }

    fn unsure(&self, limit: u32) -> Result<Vec<AcoustRow>> {
        AcoustRepo::unsure(&self.store, limit)
    }

    fn accept(&self, file_id: Id) -> Result<bool> {
        AcoustRepo::accept(&self.store, file_id, now_ms())
    }
}

/// Stops the worker when dropped.
pub struct AcoustJob {
    stop: Arc<AtomicBool>,
}

impl Drop for AcoustJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn start(host: Arc<AcoustHost>, cfg: &Config, gate: Arc<Gate>) -> AcoustJob {
    let stop = Arc::new(AtomicBool::new(false));
    let w = Worker {
        host,
        ffmpeg: cfg.ffmpeg.clone(),
        low_io: std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("ionice").is_file())),
        stop: Arc::clone(&stop),
        gate,
    };
    let spawned = std::thread::Builder::new()
        .name("acoustid".into())
        .spawn(move || w.run());
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "AcoustID job can not start");
    }
    AcoustJob { stop }
}

struct Worker {
    host: Arc<AcoustHost>,
    ffmpeg: PathBuf,
    low_io: bool,
    stop: Arc<AtomicBool>,
    gate: Arc<Gate>,
}

enum Step {
    Done,
    /// Stop this round (day, playback, bad key, no network).
    Halt,
}

impl Worker {
    fn sleep(&self, d: Duration) {
        let end = std::time::Instant::now() + d;
        while !self.stop.load(Ordering::SeqCst) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn run(self) {
        #[cfg(unix)]
        let _ = rustix::process::nice(19);
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        self.sleep(Duration::from_secs(45));
        while !self.stop.load(Ordering::SeqCst) {
            if self.gate.permit() != Permit::Any || !self.host.fingerprints_possible {
                self.sleep(IDLE);
                continue;
            }
            let Some(key) = self.host.key() else {
                self.sleep(IDLE);
                continue;
            };
            let Ok(transport) = crate::net::Transport::new() else {
                self.sleep(IDLE);
                continue;
            };
            let client = AcoustClient::new(transport, &key);
            let todo = match AcoustRepo::todo(&self.host.store, now_ms(), BATCH) {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!(error = %e, "AcoustID: the list of tracks can not be read");
                    self.sleep(BACKOFF);
                    continue;
                }
            };
            if todo.is_empty() {
                self.sleep(IDLE);
                continue;
            }
            for t in &todo {
                if self.stop.load(Ordering::SeqCst) || self.gate.permit() != Permit::Any {
                    break;
                }
                match self.one(&rt, &client, t) {
                    Step::Done => {}
                    Step::Halt => {
                        self.sleep(BACKOFF);
                        break;
                    }
                }
            }
        }
    }

    fn save(
        &self,
        t: &AcoustTodo,
        state: AcoustState,
        cand: Option<engine_domain::acoustid::AcoustCandidate>,
    ) {
        if !self.stored(t, state, cand) {
            // Unsaved results come back in the next batch: pause instead of fingerprinting them again.
            self.sleep(BACKOFF);
        }
    }

    fn stored(
        &self,
        t: &AcoustTodo,
        state: AcoustState,
        cand: Option<engine_domain::acoustid::AcoustCandidate>,
    ) -> bool {
        let row = AcoustRow {
            file_id: t.file_id,
            item_id: t.item_id,
            state,
            candidate: cand,
            checked_at: now_ms(),
            file_name: t.file_name.clone(),
        };
        match AcoustRepo::save(&self.host.store, &row) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %e, "AcoustID: a result could not be stored");
                false
            }
        }
    }

    fn one(
        &self,
        rt: &tokio::runtime::Runtime,
        client: &AcoustClient<crate::net::Transport>,
        t: &AcoustTodo,
    ) -> Step {
        let tags = tags_of_probe(t.probe_json.as_deref());
        if !needs_identification(tags.as_ref(), &t.file_name) {
            self.save(t, AcoustState::Skipped, None);
            return Step::Done;
        }
        let secs = t
            .duration_ms
            .filter(|d| *d >= 1000)
            .and_then(|d| u32::try_from(d / 1000).ok());
        let (Some(secs), Ok(path)) = (secs, self.path_of(t.file_id)) else {
            self.save(t, AcoustState::Failed, None);
            return Step::Done;
        };
        let pause = self.gate.run_flag();
        let Some(fp) = engine_ffmpeg::segments::acoustid_fingerprint(
            &self.ffmpeg,
            self.low_io,
            &path,
            &self.stop,
            &pause,
        ) else {
            self.save(t, AcoustState::Failed, None);
            return Step::Done;
        };
        match rt.block_on(client.lookup(&fp, secs)) {
            Ok(cands) => {
                let (state, best) = decide(&cands);
                self.save(t, state, best);
                self.host.set_problem(None);
                Step::Done
            }
            Err(AcoustError::BadKey) => {
                tracing::warn!("AcoustID refused the key; the job waits for a new one");
                self.host.set_problem(Some("bad_key"));
                Step::Halt
            }
            Err(e) if e.transient() => {
                tracing::info!("AcoustID: {e}; trying again later");
                self.host.set_problem(Some("unreachable"));
                Step::Halt
            }
            Err(e) => {
                tracing::warn!("AcoustID: {e}");
                self.save(t, AcoustState::Failed, None);
                Step::Done
            }
        }
    }

    fn path_of(&self, file_id: Id) -> Result<PathBuf> {
        file_path(&self.host.store, file_id)
    }
}

/// Where a live file lies, checked to be inside its library's folders.
pub(crate) fn file_path(s: &Store, file_id: Id) -> Result<PathBuf> {
    let f = FileRepo::get(s, file_id)?.ok_or(EngineError::NotFound)?;
    if f.missing_since.is_some() {
        return Err(EngineError::NotFound);
    }
    let dir = DirRepo::get(s, f.dir_id)?.ok_or(EngineError::NotFound)?;
    let lib = LibraryRepo::get(s, dir.library)?;
    engine_core::safefile::open_inside(&dir.path.join(&f.name), &lib.roots, None).map(|o| o.path)
}
