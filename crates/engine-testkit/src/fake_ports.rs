use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use engine_domain::{
    Event, EventSink, HeaderProbe, JobSink, JobSpec, ProbeBudget, ProbeError, Tier1Info,
};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Table file name -> result. Unknown names are `Unsupported`.
#[derive(Clone, Default)]
pub struct FakeHeaderProbe {
    inner: Arc<Mutex<ProbeState>>,
}

#[derive(Default)]
struct ProbeState {
    table: HashMap<String, Result<Tier1Info, ProbeError>>,
    delay: Duration,
    calls: Vec<(PathBuf, ProbeBudget)>,
}

impl FakeHeaderProbe {
    pub fn new() -> Self {
        Self::default()
    }

    /// The file named `file_name` (not the full path) probes to `info`.
    pub fn insert(&self, file_name: &str, info: Tier1Info) {
        lock(&self.inner)
            .table
            .insert(file_name.to_owned(), Ok(info));
    }

    /// The file named `file_name` fails with `error`.
    pub fn insert_error(&self, file_name: &str, error: ProbeError) {
        lock(&self.inner)
            .table
            .insert(file_name.to_owned(), Err(error));
    }

    /// Every probe call sleeps this long first (to prove that an event comes before the reads).
    pub fn set_delay(&self, delay: Duration) {
        lock(&self.inner).delay = delay;
    }

    /// The paths and budgets of all calls so far.
    pub fn calls(&self) -> Vec<(PathBuf, ProbeBudget)> {
        lock(&self.inner).calls.clone()
    }
}

impl HeaderProbe for FakeHeaderProbe {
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

    fn probe(&self, path: &Path, budget: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        let (delay, result) = {
            let mut state = lock(&self.inner);
            state.calls.push((path.to_path_buf(), budget));
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let result = state
                .table
                .get(name)
                .cloned()
                .unwrap_or(Err(ProbeError::Unsupported));
            (state.delay, result)
        };
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        result
    }
}

/// Records every enqueued job.
#[derive(Clone, Default)]
pub struct FakeJobSink {
    jobs: Arc<Mutex<Vec<JobSpec>>>,
}

impl FakeJobSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn jobs(&self) -> Vec<JobSpec> {
        lock(&self.jobs).clone()
    }
}

impl JobSink for FakeJobSink {
    fn enqueue(&self, spec: JobSpec) {
        lock(&self.jobs).push(spec);
    }
}

/// Records every emitted event, in order.
#[derive(Clone, Default)]
pub struct FakeEventSink {
    events: Arc<Mutex<Vec<Event>>>,
}

impl FakeEventSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> Vec<Event> {
        lock(&self.events).clone()
    }

    /// Takes the events recorded so far.
    pub fn take(&self) -> Vec<Event> {
        std::mem::take(&mut *lock(&self.events))
    }
}

impl EventSink for FakeEventSink {
    fn emit(&self, event: Event) {
        lock(&self.events).push(event);
    }
}
