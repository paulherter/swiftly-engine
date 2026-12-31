//! Hardware detection: real 1 s test runs (ARCH 2.6), once per card, driver, ffmpeg, kernel and
//! server version. The results stay in `<cache>/hwaccel.json`. What is about to run on a card is
//! written there first (without that, only a person starts a test): when the server or the whole
//! machine goes down in a test, the next start takes that format as hanging instead of trying it
//! again. A card that hung is only tested again by a person, also after an update.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::argv::Hw;
use crate::report::{self, Caps, DeviceReport, Hint, HwReport, Method, ProbeEnv};
use crate::tonemap::ToneMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HwInfo {
    pub key: String,
    /// `none`, `qsv` or `vaapi`.
    pub kind: String,
    pub device: Option<PathBuf>,
    /// What the chosen device decodes (proven by real runs). Empty in old cache files.
    #[serde(default)]
    pub caps: Caps,
    /// GPU decode + GPU scale + GPU H.264 encode ran as one pipeline on the chosen device.
    #[serde(default)]
    pub pipeline: bool,
    /// The full test matrix of every device, for the admin page.
    #[serde(default)]
    pub report: Option<HwReport>,
}

impl HwInfo {
    pub fn none(key: &str) -> Self {
        HwInfo {
            key: key.into(),
            kind: "none".into(),
            device: None,
            caps: Caps::default(),
            pipeline: false,
            report: None,
        }
    }

    /// May the GPU decode a source of this codec and bit depth? Only what a real run proved.
    pub fn can_hw_decode(&self, codec: &str, ten_bit: bool) -> bool {
        self.hw() != Hw::None && self.pipeline && self.caps.decodes(codec, ten_bit)
    }

    /// Takes the transcoder's choice out of a probe result: the first device that encodes H.264
    /// through QSV, VAAPI or NVENC (NVENC is argv-tested only: no NVIDIA card in the lab).
    pub fn from_report(key: &str, r: HwReport) -> Self {
        let pick = r.devices.iter().find(|d| {
            d.usable() && matches!(d.method, Some(Method::Qsv | Method::Vaapi | Method::Nvenc))
        });
        let mut i = HwInfo::none(key);
        if let Some(d) = pick {
            i.kind = match d.method {
                Some(Method::Qsv) => "qsv",
                Some(Method::Nvenc) => "nvenc",
                _ => "vaapi",
            }
            .into();
            i.device = d.node.as_deref().map(PathBuf::from);
            i.caps = d.caps.clone();
            i.pipeline = d.pipeline;
        }
        i.report = Some(r);
        i
    }

    /// The chosen device's row of the report.
    fn device_report(&self) -> Option<&crate::report::DeviceReport> {
        let r = self.report.as_ref()?;
        r.devices
            .iter()
            .find(|d| d.usable() && d.node.as_deref().map(PathBuf::from) == self.device)
    }

    /// The tone-mapping method the report proved for the chosen device.
    pub fn tonemap(&self) -> Option<ToneMap> {
        self.device_report()?
            .tonemap
            .as_deref()
            .and_then(ToneMap::from_report)
    }

    /// Intel fixed-function encoder (`EncSliceLP`) on an Intel device: `-low_power 1`.
    pub fn low_power(&self) -> bool {
        self.device_report()
            .is_some_and(|d| d.low_power && d.vendor == "intel")
    }

    /// May the chosen device encode HEVC (10-bit with `ten_bit`)? Only what a run proved.
    pub fn can_hevc_encode(&self, ten_bit: bool) -> bool {
        self.hw() != Hw::None
            && if ten_bit {
                self.caps.hevc10.enc.proven()
            } else {
                self.caps.hevc8.enc.proven()
            }
    }

    pub fn hw(&self) -> Hw {
        match self.kind.as_str() {
            "nvenc" => Hw::Nvenc,
            "qsv" => Hw::Qsv,
            "vaapi" => Hw::Vaapi,
            _ => Hw::None,
        }
    }
}

/// The cache file: the result, and what is known of every card.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    info: HwInfo,
    /// Also cards that are not here right now: they may come back.
    #[serde(default)]
    cards: Vec<Card>,
    /// The id of the card under test. Still there at the next start when the test was cut off.
    #[serde(default)]
    testing: Option<String>,
    /// What was known of it before this test.
    #[serde(default)]
    before: Option<DeviceReport>,
    /// The step that runs on it right now.
    #[serde(default)]
    running: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Card {
    id: String,
    report: DeviceReport,
    /// The kernel driver it was tested with.
    #[serde(default)]
    module: String,
}

impl Stored {
    fn set(&mut self, id: &str, module: &str, report: DeviceReport) {
        let module = module.to_owned();
        match self.cards.iter_mut().find(|c| c.id == id) {
            Some(c) => (c.report, c.module) = (report, module),
            None => self.cards.push(Card {
                id: id.to_owned(),
                report,
                module,
            }),
        }
    }

    fn knows_a_hang(&self) -> bool {
        let known = self.cards.iter().map(|c| &c.report).chain(&self.before);
        known.into_iter().any(|d| has(d, Hint::GpuHung))
    }
}

/// The test of this process: when its running step began, and whether the server is ending.
static STEP: Mutex<(Option<Instant>, bool)> = Mutex::new((None, false));

/// A step that works ends well below this. One that runs longer may be the hang itself.
const HEALTHY_STEP: Duration = Duration::from_secs(4);

/// The server ends in good order (`docker stop`, an update). A step that has only just begun says
/// nothing against its format: it is not kept as hanging, and the next start tests again. A step
/// that takes suspiciously long stays noted. Nothing is written to the file afterwards.
pub fn ending(cache: &Path) {
    let mut step = lock(&STEP);
    step.1 = true;
    if step.0.is_none_or(|t| t.elapsed() >= HEALTHY_STEP) {
        return;
    }
    let read = std::fs::read(cache.join("hwaccel.json"));
    let stored = read.ok().and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(mut s) = stored.filter(|s: &Stored| s.testing.is_some()) {
        s.running = None;
        store_ended(cache, &s);
    }
}

/// `store` of a running test: it also keeps when the step began. False when it can not be saved,
/// also because the server is ending: then nothing new may begin on a card.
fn note(cache: &Path, s: &Stored) -> bool {
    let mut step = lock(&STEP);
    if step.1 {
        return false;
    }
    let ran = step.0.take().is_some();
    if s.running.is_some() {
        let saved = store(cache, s);
        step.0 = saved.then(Instant::now);
        saved
    } else if ran {
        store_ended(cache, s)
    } else {
        store(cache, s)
    }
}

/// `store` after a step that is noted as running. When the disk is full by now, that note would
/// call a healthy format hanging at the next start, so the file goes. Not when it knows a hang:
/// better a healthy format too few than that one tried again.
fn store_ended(cache: &Path, s: &Stored) -> bool {
    let saved = store(cache, s);
    if !saved && !s.knows_a_hang() {
        let _ = std::fs::remove_file(cache.join("hwaccel.json"));
        #[cfg(unix)]
        let _ = std::fs::File::open(cache).and_then(|d| d.sync_all());
    }
    saved
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes the cache file (atomic rename), through to the disk: it has to survive a machine that
/// freezes a moment later. False when that failed.
fn store(cache: &Path, s: &Stored) -> bool {
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(cache)?;
        let tmp = cache.join("hwaccel.json.tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(s)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, cache.join("hwaccel.json"))?;
        #[cfg(unix)]
        std::fs::File::open(cache)?.sync_all()?;
        Ok(())
    };
    write()
        .inspect_err(|e| tracing::warn!(error = %e, "the hardware test can not be saved"))
        .is_ok()
}

/// What every result depends on, whatever the card.
fn machine_key(env: &ProbeEnv, ffmpeg: &str, kernel: &str) -> String {
    format!("{}|{ffmpeg}|{kernel}", env.engine)
}

/// Which cards a run tests.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Test {
    Nothing,
    /// Those without a valid result, and only when every step can be written down first.
    New,
    All,
}

/// Tests everything, also what hung before (the "Test again" button), and stores the result. A
/// person asked for it, so it also runs when nothing can be saved.
pub fn retest(env: &ProbeEnv, cache: &Path) -> HwInfo {
    run(env, cache, Test::All).unwrap_or_else(|| HwInfo::none(""))
}

/// The test the server starts on its own: only cards that are new here, have a new driver or
/// could not be opened before. What is known of the others stays, also what hung. Nothing is
/// tested when the cache can not be written: a hang would come back at every start.
pub fn test_new(env: &ProbeEnv, cache: &Path) -> HwInfo {
    run(env, cache, Test::New).unwrap_or_else(|| HwInfo::none(""))
}

/// `None` when nothing may be tested and a card has no valid result.
fn run(env: &ProbeEnv, cache: &Path, test: Test) -> Option<HwInfo> {
    let (ffmpeg, kernel) = (
        report::ffmpeg_version(&env.ffmpeg),
        report::kernel_release(),
    );
    let key = machine_key(env, &ffmpeg, &kernel);
    let mut s = match load(cache, &key) {
        Some(s) => s,
        None if test == Test::Nothing => return None,
        None => Stored {
            info: HwInfo::none(&key),
            cards: Vec::new(),
            testing: None,
            before: None,
            running: None,
        },
    };
    let mut tested = false;
    let mut devices = Vec::new();
    // Devices only ever come from the scan of `dri`, never from what a file says.
    for (node, id) in report::cards(env) {
        let node = node.as_deref();
        let Some(id) = id else {
            devices.extend(node.map(|n| report::closed(env, n, &kernel)));
            continue;
        };
        let known = (test != Test::All)
            .then(|| recall(env, cache, &mut s, &id, node))
            .flatten();
        devices.push(match known {
            Some(d) => d,
            None if test == Test::Nothing => return None,
            None => {
                tested = true;
                let old = s.cards.iter().find(|c| c.id == id);
                s.before = old.map(|c| c.report.clone());
                let module = report::module(env, node);
                let d = report::probe_card(env, node, &mut |d, running| {
                    s.set(&id, &module, d.clone());
                    s.testing = Some(id.clone());
                    s.running = running.map(str::to_owned);
                    note(cache, &s) || (test == Test::All && !lock(&STEP).1)
                });
                (s.testing, s.before, s.running) = (None, None, None);
                s.set(&id, &module, d.clone());
                note(cache, &s);
                d
            }
        });
    }
    let mut r = report::report_of(devices, ffmpeg, kernel);
    if !tested && let Some(old) = &s.info.report {
        r.probed_at = old.probed_at;
    }
    let info = HwInfo::from_report(&key, r);
    if info != s.info {
        s.info = info.clone();
        note(cache, &s);
    }
    Some(info)
}

/// The cache file. After an update of the server, of ffmpeg or of the kernel only cards with a
/// known hang are left in it: only a person tests those again. A test that was cut off is ended:
/// the step that ran counts as hanging, and nothing after it is tried. When no step ran, nothing
/// points to the card: a hang known from before stays known, else it is tested anew.
fn load(cache: &Path, key: &str) -> Option<Stored> {
    let b = std::fs::read(cache.join("hwaccel.json")).ok()?;
    let mut s: Stored = serde_json::from_slice(&b).ok()?;
    if let Some(id) = s.testing.take() {
        let (step, before) = (s.running.take(), s.before.take());
        s.cards.retain_mut(|c| {
            if c.id != id {
                return true;
            }
            if let Some(step) = &step {
                tracing::warn!(card = id, step, "the last hardware test was cut off in this step: it stays off until somebody tests again");
                report::mark_hung(&mut c.report, step);
            } else if !has(&c.report, Hint::GpuHung)
                && let Some(d) = before.as_ref().filter(|d| has(d, Hint::GpuHung))
            {
                c.report = d.clone();
            }
            has(&c.report, Hint::GpuHung)
        });
        note(cache, &s);
    }
    if s.info.key != key {
        s.cards.retain(|c| has(&c.report, Hint::GpuHung));
        key.clone_into(&mut s.info.key);
    }
    Some(s)
}

fn has(d: &DeviceReport, h: Hint) -> bool {
    d.errors.iter().any(|e| e.hint == h)
}

/// The valid result of a card. None when it was never tested, could not be, or has another driver.
/// A card that hung keeps its result whatever its driver is now: only a person tests it again.
fn recall(
    env: &ProbeEnv,
    cache: &Path,
    s: &mut Stored,
    id: &str,
    node: Option<&Path>,
) -> Option<DeviceReport> {
    let at = s.cards.iter().position(|c| c.id == id)?;
    let known = s.cards[at].report.clone();
    if !has(&known, Hint::GpuHung) {
        if has(&known, Hint::CacheNotWritable) || s.cards[at].module != report::module(env, node) {
            return None;
        }
        // No answer is no reason to test. And a name it did not give in its test is not a new
        // driver, unless the driver had failed then.
        if let Some(n) = node
            && let Some(now) = ask_driver(env, cache, s, at, n)
            && known.driver.as_ref() != Some(&now)
        {
            if known.driver.is_some() || known.errors.iter().any(|e| e.step == "vainfo") {
                return None;
            }
            s.cards[at].report.driver = Some(now);
        }
    }
    let d = &mut s.cards[at].report;
    if let Some(n) = node {
        *d = report::moved_to(d.clone(), n);
    }
    Some(d.clone())
}

/// The name of the driver a card has now. Even that question can take the machine down, so it is
/// written down as a hang first, and stays one when no answer comes.
fn ask_driver(
    env: &ProbeEnv,
    cache: &Path,
    s: &mut Stored,
    at: usize,
    node: &Path,
) -> Option<String> {
    let known = s.cards[at].report.clone();
    report::note_silent(&mut s.cards[at].report);
    let answer = note(cache, s).then(|| report::driver(env, node));
    if matches!(answer, Some(Err(report::NoAnswer))) {
        tracing::warn!(
            ?node,
            "the graphics driver does not say its name: it is not asked again until somebody tests the card"
        );
        return None;
    }
    s.cards[at].report = known;
    if answer.is_some() {
        note(cache, s);
    }
    answer?.ok()?
}

/// Detects the best working encoder. `dri` is `/dev/dri` (a parameter for tests).
pub fn detect(ffmpeg: &Path, dri: &Path, cache: &Path) -> HwInfo {
    match cached(ffmpeg, dri, cache) {
        Ok(i) => i,
        Err(env) => test_new(&env, cache),
    }
}

/// The cached result when it still fits this machine; otherwise the probe environment, so the
/// caller can run the probe where it does not block (the server starts with `none` and runs it
/// in the background). Only for the start: a test that runs now looks like one that was cut off.
pub fn cached(ffmpeg: &Path, dri: &Path, cache: &Path) -> Result<HwInfo, Box<ProbeEnv>> {
    let mut env = ProbeEnv::system(ffmpeg, cache);
    env.dri = dri.to_path_buf();
    remembered(&env, cache).ok_or_else(|| Box::new(env))
}

/// The stored result for the cards of this machine, without any encode or decode. `None` when a
/// card, its driver or a version is new.
pub fn remembered(env: &ProbeEnv, cache: &Path) -> Option<HwInfo> {
    run(env, cache, Test::Nothing)
}
