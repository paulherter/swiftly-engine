//! The sandbox. A plugin is a WebAssembly module with exactly two imports, `swiftly.call` and
//! `swiftly.take`; it has no files, no sockets, no clock, no random numbers and no threads.
//! Every event gets a fresh instance: nothing stays but what the plugin puts into its own store.
//!
//! Limits of one event: computing time, a budget of instructions (fuel), memory, the number of calls
//! to the server. Waiting for an answer from outside does not count as computing, but has an end too.
//!
//! The guest exports `memory`, `alloc(len) -> ptr` and `on_event(ptr, len) -> i32` (0 = fine). A
//! request to the server is a JSON text: `call(ptr, len)` returns the length of the answer and
//! `take(ptr, len)` copies it into the guest.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use engine_domain::{Id, NotifyEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use wasmtime::{
    Caller, Config, Engine, ExternType, Linker, Memory, Module, OptLevel, ResourceLimiter, Store,
    Trap, UpdateDeadline, bail,
};

use crate::Refusal;
use crate::manifest::{Manifest, Right};
use crate::net::{Allowed, Net, Request};
use crate::shape;

/// What one event may cost.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Own computing.
    pub compute: Duration,
    /// Own computing of all events of an hour.
    pub hour: Duration,
    /// Computing and waiting together.
    pub total: Duration,
    /// About one unit per instruction.
    pub fuel: u64,
    pub memory: usize,
    pub calls: u32,
    pub requests: u32,
    pub actions: u32,
    pub log_lines: u32,
    /// Keys and values of the plugin's store together.
    pub kv: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            compute: Duration::from_secs(5),
            hour: Duration::from_secs(300),
            total: Duration::from_secs(30),
            fuel: 1_000_000_000,
            memory: 64 << 20,
            calls: 1000,
            requests: 10,
            actions: 20,
            log_lines: 50,
            kv: 1 << 20,
        }
    }
}

/// The longest text a plugin may hand over in one call.
const MAX_CALL: usize = 3 << 20;
const MAX_LINE: usize = 500;
const MAX_KEY: usize = 200;
const MAX_KEYS: usize = 10_000;
const MAX_TABLE: usize = 100_000;

/// Something that happened, as a plugin hears it.
#[derive(Debug, Clone)]
pub struct Happened {
    pub event: NotifyEvent,
    /// The person and the title it is about. Actions reach these two and nobody else.
    pub user: Option<Id>,
    pub item: Option<Id>,
    /// The same fields as the body of a webhook.
    pub body: Value,
}

/// The things a plugin may do. None names a person or a title: they are those of the event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    MarkPlayed {},
    MarkUnplayed {},
    AddTag { tag: String },
    RemoveTag { tag: String },
    AddToCollection { collection: String },
    RemoveFromCollection { collection: String },
    Notify { text: String },
}

impl Action {
    pub fn right(&self) -> Right {
        match self {
            Action::MarkPlayed {} | Action::MarkUnplayed {} => Right::Played,
            Action::AddTag { .. } | Action::RemoveTag { .. } => Right::Tags,
            Action::AddToCollection { .. } | Action::RemoveFromCollection { .. } => {
                Right::Collections
            }
            Action::Notify { .. } => Right::Notify,
        }
    }
}

/// Carries an action out under the rules of the server. The error is a word for the plugin.
pub trait Doer: Send + Sync {
    fn act(&self, plugin: &Manifest, about: &Happened, action: &Action)
    -> Result<(), &'static str>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Op {
    Log { level: Level, text: String },
    KvGet { key: String },
    KvSet { key: String, value: String },
    KvDelete { key: String },
    Settings {},
    Http { request: Request },
    Action { action: Action },
}

/// Why an event did not get through. The settings page words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The file is gone or is not the one that was installed.
    File,
    /// It could not be started.
    Load,
    /// It crashed.
    Crash,
    /// It computed for too long.
    Time,
    Memory,
    /// Too many calls to the server.
    Calls,
    /// It said itself that it failed.
    Answer,
    /// The server ended while it was busy with it.
    Server,
    /// Nothing can be written into the folder of the plugins, so no note would be there after a
    /// crash.
    Folder,
}

pub type Kv = BTreeMap<String, String>;

/// What one event needs.
pub struct Job {
    pub manifest: Arc<Manifest>,
    pub happened: Happened,
    pub settings: Arc<BTreeMap<String, Value>>,
    pub allowed: Arc<Allowed>,
    pub kv: Arc<Kv>,
    /// Goes false when the plugin is switched off meanwhile: it can do nothing more then.
    pub on: Arc<AtomicBool>,
}

/// The place of a running plugin among those that compute. While it waits for an answer from the net
/// it lends the place to the next one.
pub struct Turn {
    pub computing: Arc<Semaphore>,
    /// How many may wait like that at a time; each keeps its memory meanwhile.
    pub waiting: Arc<Semaphore>,
    pub place: Option<OwnedSemaphorePermit>,
}

impl Turn {
    /// `None`: too many wait already, the place stays taken.
    fn lend(&mut self) -> Option<OwnedSemaphorePermit> {
        let waits = Arc::clone(&self.waiting).try_acquire_owned().ok()?;
        self.place = None;
        Some(waits)
    }

    fn take_back(&mut self, rt: &tokio::runtime::Handle) {
        let place = rt.block_on(Arc::clone(&self.computing).acquire_owned());
        self.place = place.ok();
    }
}

#[derive(Debug)]
pub struct Report {
    /// Own computing, without the waits.
    pub computed: Duration,
    pub result: Result<(), Why>,
    pub log: Vec<(Level, String)>,
    /// The store after the event, when it changed and the event got through.
    pub kv: Option<Kv>,
}

struct Guard {
    memory: usize,
    hit: bool,
}

impl ResourceLimiter for Guard {
    fn memory_growing(
        &mut self,
        _: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.memory {
            self.hit = true;
            bail!("over the memory limit");
        }
        Ok(maximum.is_none_or(|m| desired <= m))
    }

    fn table_growing(
        &mut self,
        _: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > MAX_TABLE {
            self.hit = true;
            bail!("over the table limit");
        }
        Ok(maximum.is_none_or(|m| desired <= m))
    }

    fn instances(&self) -> usize {
        1
    }
    fn memories(&self) -> usize {
        1
    }
    fn tables(&self) -> usize {
        4
    }
}

struct State {
    guard: Guard,
    limits: Limits,
    job: Job,
    doer: Arc<dyn Doer>,
    net: Arc<Net>,
    rt: tokio::runtime::Handle,
    /// End of the computing time; a wait outside moves it.
    compute_until: Instant,
    until: Instant,
    waited: Duration,
    turn: Option<Turn>,
    answer: Vec<u8>,
    calls: u32,
    requests: u32,
    actions: u32,
    log: Vec<(Level, String)>,
    kv: Option<Kv>,
    why: Option<Why>,
}

pub struct Runtime {
    engine: Engine,
    linker: Linker<State>,
    net: Arc<Net>,
    /// One translation at a time: it can take a second and a few hundred megabytes.
    translating: Mutex<()>,
}

fn load(e: impl std::fmt::Display) -> Refusal {
    Refusal::Invalid(format!("module: {e}"))
}

impl Runtime {
    /// `loopback`: only for tests, see [`Net::new`].
    pub fn new(loopback: bool) -> Result<Runtime, String> {
        let mut c = Config::new();
        c.consume_fuel(true)
            .epoch_interruption(true)
            // Less work and memory for a file nobody knows; the plugins do little computing.
            .cranelift_opt_level(OptLevel::None)
            // Every access is checked in the code itself, so the server keeps its own signal handlers
            // and no gigabytes of address space are set aside per instance.
            .signals_based_traps(false)
            .memory_reservation(0)
            .memory_guard_size(0)
            .memory_reservation_for_growth(1 << 20)
            .max_wasm_stack(512 << 10)
            .wasm_memory64(false)
            .wasm_multi_memory(false)
            .wasm_relaxed_simd(false);
        let engine = Engine::new(&c).map_err(|e| format!("{e:#}"))?;
        let mut linker = Linker::new(&engine);
        linker
            .func_wrap("swiftly", "call", call)
            .and_then(|l| l.func_wrap("swiftly", "take", take))
            .map_err(|e| format!("{e:#}"))?;
        Ok(Runtime {
            engine,
            linker,
            net: Arc::new(Net::new(loopback)?),
            translating: Mutex::default(),
        })
    }

    pub fn net(&self) -> Arc<Net> {
        Arc::clone(&self.net)
    }

    /// One step of the clock running plugins are measured by.
    pub fn tick(&self) {
        self.engine.increment_epoch();
    }

    /// Compiles a module and checks what it asks for, without running any of it.
    pub fn compile(&self, wasm: &[u8]) -> Result<Module, Refusal> {
        self.compile_after(wasm, || true)
    }

    /// `first` runs when it is this file's turn, right before the translation; without its yes there
    /// is none.
    pub fn compile_after(
        &self,
        wasm: &[u8],
        first: impl FnOnce() -> bool,
    ) -> Result<Module, Refusal> {
        shape::check(wasm)?;
        let _one = self
            .translating
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !first() {
            return Err(load("not now"));
        }
        let m = Module::from_binary(&self.engine, wasm).map_err(|e| load(format!("{e:#}")))?;
        for i in m.imports() {
            if i.module() != "swiftly" || !matches!(i.name(), "call" | "take") {
                return Err(load(format!("asks for {}.{}", i.module(), i.name())));
            }
        }
        for (name, params, results) in [("alloc", 1, 1), ("on_event", 2, 1)] {
            let fits = matches!(m.get_export(name), Some(ExternType::Func(f))
                if f.params().len() == params && f.results().len() == results
                    && f.params().chain(f.results()).all(|t| t.is_i32()));
            if !fits {
                return Err(load(format!("has no function {name}")));
            }
        }
        if !matches!(m.get_export("memory"), Some(ExternType::Memory(_))) {
            return Err(load("has no memory"));
        }
        Ok(m)
    }

    /// Gives one event to a fresh instance. Blocking: call it off the async threads, while
    /// somebody calls [`Runtime::tick`].
    pub fn run(
        &self,
        module: &Module,
        job: Job,
        limits: Limits,
        doer: Arc<dyn Doer>,
        rt: tokio::runtime::Handle,
    ) -> Report {
        self.run_in_turn(module, job, limits, doer, rt, None)
    }

    /// [`Runtime::run`] for one of several plugins.
    pub fn run_in_turn(
        &self,
        module: &Module,
        job: Job,
        limits: Limits,
        doer: Arc<dyn Doer>,
        rt: tokio::runtime::Handle,
        turn: Option<Turn>,
    ) -> Report {
        let now = Instant::now();
        let body = job.happened.body.to_string();
        let fuel = limits.fuel;
        let mut store = Store::new(
            &self.engine,
            State {
                guard: Guard {
                    memory: limits.memory,
                    hit: false,
                },
                compute_until: now + limits.compute,
                until: now + limits.total,
                waited: Duration::ZERO,
                turn,
                limits,
                job,
                doer,
                net: Arc::clone(&self.net),
                rt,
                answer: Vec::new(),
                calls: 0,
                requests: 0,
                actions: 0,
                log: Vec::new(),
                kv: None,
                why: None,
            },
        );
        store.limiter(|s| &mut s.guard);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|cx| {
            let (s, now) = (cx.data(), Instant::now());
            let over =
                now >= s.compute_until || now >= s.until || !s.job.on.load(Ordering::Acquire);
            Ok(if over {
                UpdateDeadline::Interrupt
            } else {
                UpdateDeadline::Continue(1)
            })
        });
        let ran = store
            .set_fuel(fuel)
            .and_then(|()| self.go(module, &mut store, body.as_bytes()));
        let s = store.into_data();
        let result = match ran {
            Ok(0) => Ok(()),
            Ok(_) => Err(Why::Answer),
            Err(e) => Err(if let Some(w) = s.why {
                w
            } else if s.guard.hit {
                Why::Memory
            } else {
                match e.downcast_ref::<Trap>() {
                    Some(Trap::OutOfFuel | Trap::Interrupt) => Why::Time,
                    _ => Why::Crash,
                }
            }),
        };
        Report {
            computed: now.elapsed().saturating_sub(s.waited),
            kv: s.kv.filter(|_| result.is_ok()),
            log: s.log,
            result,
        }
    }

    fn go(&self, module: &Module, store: &mut Store<State>, body: &[u8]) -> wasmtime::Result<i32> {
        let i = self.linker.instantiate(&mut *store, module)?;
        let alloc = i.get_typed_func::<i32, i32>(&mut *store, "alloc")?;
        let on_event = i.get_typed_func::<(i32, i32), i32>(&mut *store, "on_event")?;
        let len = i32::try_from(body.len())?;
        let ptr = alloc.call(&mut *store, len)?;
        let Some(mem) = i.get_memory(&mut *store, "memory") else {
            bail!("no memory");
        };
        mem.write(&mut *store, ptr as u32 as usize, body)?;
        on_event.call(&mut *store, (ptr, len))
    }
}

fn memory(c: &mut Caller<'_, State>) -> wasmtime::Result<Memory> {
    match c.get_export("memory").and_then(|e| e.into_memory()) {
        Some(m) => Ok(m),
        None => bail!("no memory"),
    }
}

/// `swiftly.call(ptr, len) -> length of the answer`.
fn call(mut c: Caller<'_, State>, ptr: i32, len: i32) -> wasmtime::Result<i32> {
    let mem = memory(&mut c)?;
    let (ptr, len) = (ptr as u32 as usize, len as u32 as usize);
    let (data, s) = mem.data_and_store_mut(&mut c);
    s.calls += 1;
    if s.calls > s.limits.calls || len > MAX_CALL {
        s.why = Some(Why::Calls);
        bail!("too many or too long calls");
    }
    if !s.job.on.load(Ordering::Acquire) || Instant::now() >= s.until {
        s.why = Some(Why::Time);
        bail!("over");
    }
    let Some(text) = ptr.checked_add(len).and_then(|end| data.get(ptr..end)) else {
        bail!("points outside of its memory");
    };
    let answer = match serde_json::from_slice::<Op>(text) {
        Ok(op) => s.answer(op),
        Err(_) => Err("not_understood"),
    };
    s.answer = match answer {
        Ok(mut v) => {
            v["ok"] = json!(true);
            v
        }
        Err(e) => json!({"ok": false, "error": e}),
    }
    .to_string()
    .into_bytes();
    Ok(i32::try_from(s.answer.len())?)
}

/// `swiftly.take(ptr, len) -> bytes copied`: the answer of the last call.
fn take(mut c: Caller<'_, State>, ptr: i32, len: i32) -> wasmtime::Result<i32> {
    let mem = memory(&mut c)?;
    let (data, s) = mem.data_and_store_mut(&mut c);
    let (ptr, n) = (ptr as u32 as usize, s.answer.len().min(len as u32 as usize));
    let Some(to) = ptr.checked_add(n).and_then(|end| data.get_mut(ptr..end)) else {
        bail!("points outside of its memory");
    };
    to.copy_from_slice(&s.answer[..n]);
    s.answer = Vec::new();
    Ok(i32::try_from(n)?)
}

/// One line for the log: no control characters, not endless.
fn line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_LINE)
        .collect()
}

impl State {
    fn answer(&mut self, op: Op) -> Result<Value, &'static str> {
        match op {
            Op::Log { level, text } => {
                if self.log.len() >= self.limits.log_lines as usize {
                    return Err("too_many");
                }
                self.log.push((level, line(&text)));
                Ok(json!({}))
            }
            Op::KvGet { key } => {
                let kv = self.kv.as_ref().unwrap_or(&self.job.kv);
                Ok(json!({"value": kv.get(&key)}))
            }
            Op::KvSet { key, value } => {
                if key.is_empty() || key.len() > MAX_KEY {
                    return Err("key_not_valid");
                }
                let now = self.kv.as_ref().unwrap_or(&self.job.kv);
                let used: usize = now
                    .iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(k, v)| k.len() + v.len())
                    .sum();
                if used + key.len() + value.len() > self.limits.kv
                    || (now.len() >= MAX_KEYS && !now.contains_key(&key))
                {
                    return Err("store_full");
                }
                self.kv_mut().insert(key, value);
                Ok(json!({}))
            }
            Op::KvDelete { key } => {
                self.kv_mut().remove(&key);
                Ok(json!({}))
            }
            Op::Settings {} => Ok(json!({"settings": &*self.job.settings})),
            Op::Http { request } => {
                self.requests += 1;
                if self.requests > self.limits.requests {
                    return Err("too_many");
                }
                let from = Instant::now();
                let left = self.until.saturating_duration_since(from);
                let lent = self.turn.as_mut().and_then(Turn::lend);
                let sent = self
                    .rt
                    .block_on(self.net.send(&self.job.allowed, request, left));
                if let (Some(_), Some(turn)) = (&lent, &mut self.turn) {
                    let answered = Instant::now();
                    turn.take_back(&self.rt);
                    // Standing in line is not its own time.
                    self.until += answered.elapsed();
                }
                self.compute_until += from.elapsed();
                self.waited += from.elapsed();
                sent.map(|a| json!(a))
            }
            Op::Action { action } => {
                if !self.job.manifest.may(action.right()) {
                    return Err("right_missing");
                }
                self.actions += 1;
                if self.actions > self.limits.actions {
                    return Err("too_many");
                }
                self.doer
                    .act(&self.job.manifest, &self.job.happened, &action)
                    .map(|()| json!({}))
            }
        }
    }

    fn kv_mut(&mut self) -> &mut Kv {
        self.kv.get_or_insert_with(|| (*self.job.kv).clone())
    }
}
