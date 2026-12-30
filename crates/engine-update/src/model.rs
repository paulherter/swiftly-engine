//! Random sequences of everything that happens to a server (updates good and bad, crashes, power
//! cuts after every single write, rotten bytes, files and folders that can not be read, a damaged
//! state file, a disk that is full for the launcher or for the engine, an admin command in the middle
//! of a start, going back once and twice, restores, a second start, newer and older images) against the real launcher. A tiny fake engine (this very test program,
//! started by a script) keeps a database file, applies staged copies and hands over like the real
//! one. After every step one of two things holds: a server runs on a database that has everything
//! people did, or nothing runs, people are told why with good reason, and all data is on the disk.
//! What going back replaces is kept too, unless the dry run named the file that goes.
//!
//! `MODEL_SEED=<n>` repeats one sequence, `MODEL_SECS=<n>` changes how long the random part runs.
#![allow(clippy::unwrap_used, clippy::panic, clippy::exit, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use rustix::process::{Pid, Signal, WaitOptions, kill_process, waitpid};

use crate::cut::play::{Cut, FULL, LEFT, MEDDLE, SAID};
use crate::disk::schema_of;
use crate::go_back::go_back;
use crate::kept;
use crate::launcher::{MAX_STARTS, Opts, run_with};
use crate::manifest::platform;
use crate::store::tests::{key, write_release};
use crate::store::{self, Layout, State};
use crate::version::newer;

// ---- the database of the fake engine ----

/// A file with the head of a SQLite database, a line per thing people did and a checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Db {
    schema: u32,
    did: Vec<String>,
}

fn sum(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| {
        (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Waits until files written from now on are newer than all before. Between two things people do
/// lies more than that, but file times move on in steps, on some kernels only every 10 ms (GitHub's
/// arm64 machines), and a sequence here does a week's work within one of them.
fn clock_moves_on() {
    let probe = tempfile::NamedTempFile::new().unwrap();
    let time = || fs::metadata(probe.path()).unwrap().modified().unwrap();
    let before = time();
    while time() == before {
        std::thread::sleep(Duration::from_micros(200));
        fs::write(probe.path(), b"x").unwrap();
    }
}

impl Db {
    fn bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; 100];
        b[..15].copy_from_slice(b"SQLite format 3");
        b[60..64].copy_from_slice(&self.schema.to_be_bytes());
        for d in &self.did {
            b.extend_from_slice(d.as_bytes());
            b.push(b'\n');
        }
        let s = sum(&b);
        b.extend_from_slice(&s.to_be_bytes());
        b
    }

    fn read(p: &Path) -> Option<Db> {
        let b = fs::read(p).ok()?;
        let (body, s) = b.split_at_checked(b.len().checked_sub(8)?)?;
        if body.len() < 100 || s != sum(body).to_be_bytes() {
            return None;
        }
        Some(Db {
            schema: schema_of(p)?,
            did: String::from_utf8_lossy(&body[100..])
                .lines()
                .map(str::to_owned)
                .collect(),
        })
    }

    fn write(&self, p: &Path) {
        clock_moves_on();
        let tmp = p.with_extension("engine-tmp");
        fs::write(&tmp, self.bytes()).unwrap();
        fs::rename(&tmp, p).unwrap();
    }

    fn has(&self, all: &[String]) -> bool {
        all.iter().all(|d| self.did.contains(d))
    }
}

// ---- the fake engine ----

struct Engine {
    root: PathBuf,
    config: PathBuf,
    /// The power goes after so many of its writes.
    left: Option<u32>,
}

impl Engine {
    fn note(&self, line: &str) {
        let mut f = fs::File::options()
            .create(true)
            .append(true)
            .open(self.root.join("journal"))
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    fn power_cut(&self) -> ! {
        fs::write(self.root.join("power-cut"), b"").unwrap();
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// The real code, which counts its steps itself.
    fn cuts<T>(&mut self, f: impl FnOnce() -> T) -> T {
        LEFT.set(self.left);
        match catch_unwind(AssertUnwindSafe(f)) {
            Ok(t) => {
                self.left = LEFT.take();
                t
            }
            Err(e) if e.is::<Cut>() => self.power_cut(),
            Err(e) => std::panic::resume_unwind(e),
        }
    }

    fn step(&mut self) {
        match self.left {
            Some(0) => self.power_cut(),
            Some(n) => self.left = Some(n - 1),
            None => {}
        }
    }

    fn did_something(&mut self, db: &mut Db, v: &str) {
        let ids = self.root.join("ids");
        let n = fs::read(&ids).map_or(0, |b| b.len());
        fs::write(&ids, vec![b'x'; n + 1]).unwrap();
        let id = format!("{v}#{n}");
        db.did.push(id.clone());
        db.write(&self.config.join("engine.db"));
        self.note(&format!("wrote {id}"));
        self.step();
    }

    fn play(&mut self, v: &str, own: u32, mode: &str) -> i32 {
        let (live, pending) = (
            self.config.join("engine.db"),
            self.config.join("restore-pending.db"),
        );
        let back = std::env::var("SWIFTLY_ROLLED_BACK").is_ok();
        self.note(&format!("start {v}"));
        // Too little room: like the real one it touches nothing before the way back is free.
        let first = std::env::var("SWIFTLY_FIRST_START").is_ok();
        if self.root.join("tight").exists() && (first || (back && pending.exists())) {
            self.note("no room");
            return 75;
        }
        if pending.exists() {
            if Db::read(&pending).is_none() {
                if back {
                    self.note("copy refused");
                    return 1;
                }
                fs::remove_file(&pending).unwrap();
            } else {
                if live.exists() {
                    let unused = std::env::var("SWIFTLY_DATABASE_UNUSED").is_ok();
                    let config = self.config.clone();
                    let place = self.cuts(|| kept::make_place(&config, unused).unwrap());
                    fs::rename(&live, place).unwrap();
                    self.step();
                }
                fs::rename(&pending, &live).unwrap();
                self.step();
                let config = self.config.clone();
                self.cuts(|| kept::tidy(&config));
            }
        } else {
            let config = self.config.clone();
            self.cuts(|| kept::tidy(&config));
        }
        let mut db = Db::read(&live).unwrap_or(Db {
            schema: own,
            did: Vec::new(),
        });
        if db.schema > own {
            self.note(&format!("refused {v} {}", db.schema));
            return 1;
        }
        if db.schema < own {
            db.write(&self.config.join(format!("backups/pre-{own}.db")));
            self.step();
            db.schema = own;
            db.write(&live);
            self.step();
        }
        match mode {
            "crash" => return 3,
            "late" => return 75,
            "hang" => loop {
                std::thread::sleep(Duration::from_secs(1));
            },
            _ => {}
        }
        let ready = std::env::var("SWIFTLY_READY_FILE").unwrap();
        let says = if mode == "wrong" { "0.0.7" } else { v };
        store::write_atomic(Path::new(&ready), format!("{says} {own}").as_bytes(), 0o644).unwrap();
        self.step();
        if mode == "wrong" {
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        self.note(&format!("up {v}"));
        self.did_something(&mut db, v);
        if mode == "loop" {
            return 9;
        }
        let act = fs::read_to_string(self.root.join("act")).unwrap_or_default();
        let _ = fs::remove_file(self.root.join("act"));
        let words: Vec<&str> = act.split_whitespace().collect();
        let copies = self.config.join("backups");
        match words[..] {
            ["update", to, copy] => {
                let layout = Layout::new(&self.config);
                db.write(&copies.join(copy));
                self.step();
                fs::write(layout.restart_file(), to).unwrap();
                self.step();
                // People go on until the database closes.
                self.did_something(&mut db, v);
                db.write(&copies.join(copy));
                self.step();
                self.note(&format!("handed {to} {copy} {v}"));
                fs::write(layout.version_dir(to).unwrap().join(store::SNAPSHOT), copy).unwrap();
                self.step();
                0
            }
            ["restore", copy] => {
                let n = fs::read(self.root.join("ids")).map_or(0, |b| b.len());
                db.write(&copies.join(format!("pre-restore-20261222-{n:06}.db")));
                self.step();
                self.note(&format!("restoring {copy}"));
                Db::read(&copies.join(copy)).unwrap().write(&pending);
                self.step();
                0
            }
            ["crash"] => 9,
            ["wait"] => loop {
                std::thread::sleep(Duration::from_secs(1));
            },
            _ => 0,
        }
    }
}

/// Not a test: the scripts that play an engine start this program with only this "test".
#[test]
fn fake_engine() {
    let Ok(v) = std::env::var("FAKE_V") else {
        return;
    };
    let root = PathBuf::from(std::env::var("FAKE_ROOT").unwrap());
    fs::write(root.join("pid"), std::process::id().to_string()).unwrap();
    let left = fs::read_to_string(root.join("cut")).ok();
    let mut e = Engine {
        config: root.join("config"),
        left: left.and_then(|s| s.parse().ok()),
        root,
    };
    let lock = fs::File::create(e.root.join("engine-lock")).unwrap();
    if lock.try_lock().is_err() {
        e.note("two engines");
        std::process::exit(90);
    }
    let own = std::env::var("FAKE_S").unwrap().parse().unwrap();
    let mode = std::env::var("FAKE_MODE").unwrap();
    let code = e.play(&v, own, &mode);
    std::process::exit(code);
}

// ---- the world around the launcher ----

/// xorshift: the same sequence for the same seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from((self.0 >> 11) % n as u64).unwrap()
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn pick<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        (!all.is_empty()).then(|| &all[self.below(all.len())])
    }
}

/// The schema of version `0.<i>.0`.
const SCHEMAS: [u32; 16] = [1, 1, 1, 2, 2, 3, 3, 3, 4, 5, 5, 6, 6, 6, 7, 7];

fn name(i: usize) -> String {
    format!("0.{i}.0")
}

#[derive(Debug, PartialEq)]
enum Ends {
    /// The launcher ended with this code.
    Code(i32),
    /// People were told why nothing runs.
    Told(String),
    /// The power went.
    Cut,
}

#[derive(Debug, PartialEq, Clone)]
enum Now {
    Runs(String),
    Told(String),
}

/// Faults of one step.
#[derive(Default, Clone, Copy, Debug)]
struct Luck {
    launcher_cut: Option<u32>,
    engine_cut: Option<u32>,
    /// The launcher can write nothing.
    full: bool,
    /// Small files fit, but the engine finds too little room for its database.
    tight: bool,
    /// An admin command writes to the database just before a first start begins.
    meddle: bool,
}

impl Luck {
    fn none(self) -> bool {
        self.uncut() && !self.full && !self.tight && !self.meddle
    }
    fn uncut(self) -> bool {
        self.launcher_cut.is_none() && self.engine_cut.is_none()
    }
}

struct World {
    tmp: tempfile::TempDir,
    sk: SigningKey,
    pk: [u8; 32],
    image: usize,
    copies: usize,
    /// What people did and nobody was told to be lost. More than one while a cut leaves it open
    /// whether a wanted loss has happened yet.
    did: Vec<Vec<String>>,
    /// Databases that people gave up when they went back: each is still somewhere.
    owed: Vec<Vec<String>>,
    /// A folder or the state file can not be read right now.
    blocked: bool,
    /// The updates that were handed over: version, copy, version before.
    handed: Vec<(String, String, String)>,
    modes: BTreeMap<String, &'static str>,
    /// The version that runs is a download (an image that is replaced is no way back).
    from_download: bool,
    /// Crashes and power cuts of each update after it came up: enough of them look like a loop.
    bumps: BTreeMap<String, u32>,
    read: usize,
    story: String,
}

/// A clock for "this never ends".
const FOREVER: Duration = Duration::from_secs(60);

impl World {
    fn new() -> World {
        let (sk, pk) = key();
        let w = World {
            tmp: tempfile::tempdir().unwrap(),
            sk,
            pk,
            image: 1,
            copies: 0,
            did: vec![vec!["first".into()]],
            owed: Vec::new(),
            blocked: false,
            handed: Vec::new(),
            modes: BTreeMap::new(),
            from_download: false,
            bumps: BTreeMap::new(),
            read: 0,
            story: String::new(),
        };
        fs::create_dir_all(w.config().join("backups")).unwrap();
        Db {
            schema: SCHEMAS[1],
            did: vec!["first".into()],
        }
        .write(&w.config().join("engine.db"));
        w
    }

    fn root(&self) -> &Path {
        self.tmp.path()
    }
    fn config(&self) -> PathBuf {
        self.root().join("config")
    }
    fn layout(&self) -> Layout {
        Layout::new(&self.config())
    }
    fn state(&self) -> State {
        State::load(&self.layout())
    }

    fn script(&self, i: usize, mode: &str) -> Vec<u8> {
        format!(
            "#!/bin/sh\nFAKE_V={} FAKE_S={} FAKE_MODE={mode} FAKE_ROOT='{}' exec '{}' --exact model::fake_engine --nocapture >/dev/null 2>&1\n",
            name(i),
            SCHEMAS[i],
            self.root().display(),
            std::env::current_exe().unwrap().display()
        )
        .into_bytes()
    }

    fn opts(&self) -> Opts {
        use std::os::unix::fs::PermissionsExt;
        let image = self.root().join(format!("image-{}", self.image));
        if !image.exists() {
            fs::write(&image, self.script(self.image, "good")).unwrap();
            fs::set_permissions(&image, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Opts {
            config_dir: self.config(),
            image_binary: image,
            image_version: name(self.image),
            image_schema: Some(SCHEMAS[self.image]),
            key: Some(self.pk),
            platform: platform(),
            ready_timeout: Duration::from_secs(4),
            stop_timeout: Duration::from_secs(20),
            read_again: Duration::from_millis(5),
            settled_after: Duration::from_secs(3600),
            port: None,
            check_copy: Some(|p| Db::read(p).is_some()),
            args: Vec::new(),
            env: Vec::new(),
        }
    }

    /// Kills the engine of a launcher that is gone, like a power cut does.
    fn kill_engine(&self) {
        let pid = fs::read_to_string(self.root().join("pid"))
            .ok()
            .and_then(|s| s.parse().ok())
            .and_then(Pid::from_raw);
        // Only a child of this process that still runs.
        if let Some(pid) = pid
            && let Ok(None) = waitpid(Some(pid), WaitOptions::NOHANG)
        {
            kill_process(pid, Signal::KILL).unwrap();
            let _ = waitpid(Some(pid), WaitOptions::empty());
        }
    }

    /// One `docker start`, until the launcher ends.
    fn start(&self, luck: Luck) -> Ends {
        let o = self.opts();
        let (cut_file, power) = (self.root().join("cut"), self.root().join("power-cut"));
        match luck.engine_cut {
            Some(n) => fs::write(&cut_file, n.to_string()).unwrap(),
            None => drop(fs::remove_file(&cut_file)),
        }
        let tight = self.root().join("tight");
        if luck.tight {
            fs::write(&tight, b"").unwrap();
        }
        if luck.meddle {
            let (config, root) = (self.config(), self.root().to_owned());
            MEDDLE.set(Some(Box::new(move || {
                let live = config.join("engine.db");
                if let Some(mut db) = Db::read(&live) {
                    let e = Engine {
                        root,
                        config,
                        left: None,
                    };
                    let id = format!("admin#{}", db.did.len());
                    db.did.push(id.clone());
                    db.write(&live);
                    e.note(&format!("wrote {id}"));
                }
            })));
        }
        SAID.with_borrow_mut(Vec::clear);
        LEFT.set(luck.launcher_cut);
        FULL.set(luck.full);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        // Somebody read the word and stopped the container.
        let stopped = std::cell::Cell::new(false);
        let look = async {
            let mut told: Option<Instant> = None;
            loop {
                tokio::time::sleep(Duration::from_millis(5)).await;
                if power.exists() {
                    return Ends::Cut;
                }
                if told.is_none() && SAID.with_borrow(|s| !s.is_empty()) {
                    told = Some(Instant::now());
                }
                // Time for a second look of the launcher; then somebody stops the container.
                if told.is_some_and(|t| t.elapsed() > Duration::from_millis(120)) {
                    stopped.set(true);
                    let _ = tx.send(Signal::TERM).await;
                    std::future::pending::<()>().await;
                }
            }
        };
        let r = catch_unwind(AssertUnwindSafe(|| {
            rt.block_on(async {
                tokio::select! {
                    c = run_with(&o, rx) => Ends::Code(c),
                    e = look => e,
                    () = tokio::time::sleep(FOREVER) => panic!("the launcher does not end"),
                }
            })
        }));
        LEFT.set(None);
        FULL.set(false);
        MEDDLE.set(None);
        let _ = fs::remove_file(&tight);
        drop(rt);
        let ends = match r {
            Ok(Ends::Code(c)) => match SAID.with_borrow(|s| s.last().cloned()) {
                Some(why) if c == 0 && stopped.get() => Ends::Told(why),
                _ => Ends::Code(c),
            },
            Ok(e) => e,
            Err(e) if e.is::<Cut>() => Ends::Cut,
            Err(e) => std::panic::resume_unwind(e),
        };
        if ends == Ends::Cut {
            self.kill_engine();
            let _ = fs::remove_file(&power);
        }
        let _ = fs::remove_file(&cut_file);
        ends
    }

    /// Every start that did not end well counts against the update that is young.
    fn count(&mut self, ends: &Ends) {
        if matches!(ends, Ends::Cut | Ends::Code(1..)) {
            // In its first start it is not the last update yet.
            let st = self.state();
            let tried = st.trying.map(|t| t.version);
            for v in tried.into_iter().chain(st.last.map(|l| l.version)) {
                *self.bumps.entry(v).or_default() += 1;
            }
        }
    }

    /// What the engines noted since the last look.
    fn fresh(&self) -> String {
        let all = fs::read_to_string(self.root().join("journal")).unwrap_or_default();
        all[self.read..].to_owned()
    }

    /// Takes over what the engines noted; the version that came up last.
    fn hear(&mut self) -> Option<String> {
        let new = self.fresh();
        self.read += new.len();
        let mut up = None;
        for l in new.lines() {
            match l.split_whitespace().collect::<Vec<_>>()[..] {
                ["wrote", id] => {
                    for d in &mut self.did {
                        d.push(id.to_owned());
                    }
                }
                ["up", v] => up = Some(v.to_owned()),
                ["handed", to, copy, from] => {
                    self.handed.push((
                        to.to_owned(),
                        copy.to_owned(),
                        if self.from_download { from } else { "" }.to_owned(),
                    ));
                }
                ["restoring", copy] => {
                    // The page can not say which kept file goes when there are many.
                    let full = self.kept().len() >= kept::KEEP;
                    let sure = |w: &World, o: &Vec<String>| {
                        w.holders(o).iter().any(|f| !f.contains("before-restore"))
                    };
                    let owed = std::mem::take(&mut self.owed);
                    self.owed = owed
                        .into_iter()
                        .filter(|o| !full || sure(self, o))
                        .collect();
                    self.may_be(copy);
                }
                ["two", ..] => self.fail("two engines at the same time"),
                ["refused", v, s] => self.fail(&format!(
                    "{v} was started on a database of schema {s}, which it does not know"
                )),
                _ => {}
            }
        }
        up
    }

    /// The files of this version are good, or its second copy is. Asked of the files themselves, not
    /// of the code that decides.
    fn whole(&self, v: &str) -> bool {
        let (l, image) = (self.layout(), name(self.image));
        v == image
            || store::verify_dir(&l, v, &self.pk, &image, platform()).is_ok()
            || store::spare_is_good(&l, v, &self.pk, &image, platform())
    }

    /// Nothing happened that is a reason to run anything else than `v`.
    fn still(&self, v: &str, now: &Now) {
        let calm = !self.may_look_like_a_loop(v);
        let fine = match now {
            Now::Runs(x) if x == v => true,
            _ if calm => false,
            // Given up: the version before with the same database, or a question to people.
            Now::Runs(x) => newer(v, x) && self.state().is_bad(v),
            Now::Told(why) => why.contains("crashed"),
        };
        if !fine {
            self.fail(&format!("{v} has to run, got {now:?}"));
        }
    }

    fn may_look_like_a_loop(&self, v: &str) -> bool {
        self.modes.get(v) == Some(&"loop")
            || self.bumps.get(v).copied().unwrap_or(0) + 1 >= MAX_STARTS
    }

    /// "It crashed" is only said of a version that did.
    fn check_blame(&self, why: &str) {
        let last = self.state().last.map(|l| l.version).unwrap_or_default();
        if why.contains("crashed") && !self.may_look_like_a_loop(&last) {
            self.fail(&format!("told ({why}), but {last} did not crash"));
        }
    }

    /// The databases that were put away, by file name.
    fn kept(&self) -> Vec<String> {
        fs::read_dir(self.config())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(kept::LAST))
            .collect()
    }

    /// The files that hold all of this.
    fn holders(&self, all: &[String]) -> Vec<String> {
        [self.config(), self.config().join("backups")]
            .iter()
            .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
            .filter(|e| Db::read(&e.path()).is_some_and(|db| db.has(all)))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    fn check_owed(&self) {
        for o in &self.owed {
            if self.holders(o).is_empty() {
                self.fail(&format!(
                    "a database that was replaced by going back is gone without a word: {o:?}"
                ));
            }
        }
    }

    /// The last update that was not undone already.
    fn latest(&self) -> Option<(String, String, String)> {
        let (st, here) = (self.state(), self.layout().versions());
        self.handed
            .iter()
            .rev()
            .find(|(v, ..)| {
                // Not one that waits for the next press: it changed nothing.
                let waits = crate::disk::is_new(&self.layout(), v)
                    && !self
                        .layout()
                        .version_dir(v)
                        .is_some_and(|d| d.join(store::SNAPSHOT).exists());
                !st.is_bad(v) && here.contains(v) && !waits
            })
            .cloned()
    }

    /// Somebody wants the database of this copy and knows what that loses.
    fn may_be(&mut self, copy: &str) {
        if let Some(db) = Db::read(&self.config().join("backups").join(copy)) {
            self.did.push(db.did);
        }
    }

    fn fail(&self, why: &str) -> ! {
        let mut files: Vec<String> = Vec::new();
        for d in [
            self.config(),
            self.config().join("updates"),
            self.config().join("backups"),
        ] {
            for e in fs::read_dir(d).into_iter().flatten().flatten() {
                let db = Db::read(&e.path()).map_or(String::new(), |d| format!("{d:?}"));
                files.push(format!("{} {db}", e.path().display()));
            }
        }
        panic!(
            "{why}\n{}\nimage {}\nexpected {:?}\n{:#?}\n{}",
            self.story,
            name(self.image),
            self.did,
            self.state(),
            files.join("\n")
        );
    }

    /// Starts the container like Docker does, again and again, until a server runs or people are
    /// told why not; then everything is checked.
    fn server(&mut self, luck: Luck) -> Now {
        let mut luck = luck;
        for _ in 0..14 {
            let ends = self.start(luck);
            let _ = write!(self.story, " {ends:?};");
            let told_full = luck.full || luck.tight;
            luck = Luck::default();
            self.count(&ends);
            let up = self.hear();
            match (ends, up) {
                (Ends::Code(0), Some(v)) => {
                    self.check_runs(&v);
                    return Now::Runs(v);
                }
                (Ends::Code(0), None) => self.fail("ended well without a server"),
                // The disk has room again: another start.
                (Ends::Told(why), _) if told_full => self.check_blame(&why),
                (Ends::Told(why), _) => {
                    self.check_told(&why);
                    return Now::Told(why);
                }
                (Ends::Code(_) | Ends::Cut, _) => {}
            }
        }
        self.fail("neither a server nor a word: a restart loop")
    }

    fn check_runs(&mut self, v: &str) {
        self.check_owed();
        let kept = self.kept();
        if kept.len() > kept::KEEP {
            self.fail(&format!("the folder grows: {kept:?}"));
        }
        // A restored copy that waits for the next start is the database already.
        let waits = Db::read(&self.config().join("restore-pending.db"));
        let Some(db) = waits.or_else(|| Db::read(&self.config().join("engine.db"))) else {
            self.fail("the database is damaged")
        };
        let mut kept: Vec<Vec<String>> = self.did.iter().filter(|d| db.has(d)).cloned().collect();
        kept.sort_by_key(|d| std::cmp::Reverse(d.len()));
        if kept.is_empty() {
            self.fail(&format!(
                "{v} runs, but something people did is gone: {db:?}"
            ));
        }
        kept.truncate(1);
        self.did = kept;
        // The way back of an update that is not settled yet stays.
        let st = self.state();
        if let (Some(l), Some((to, _, from))) = (&st.last, &self.latest())
            && l.version == *to
            && v == to
            && !l.settled
            && !from.is_empty()
            && newer(from, &name(self.image))
            && !self.layout().versions().contains(from)
        {
            self.fail(&format!("{v} is young and its way back {from} is gone"));
        }
    }

    fn all_data_is_there(&self) -> bool {
        let backups = self.config().join("backups");
        [self.config(), backups]
            .iter()
            .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
            .filter_map(|e| Db::read(&e.path()))
            .any(|db| self.did.iter().any(|d| db.has(d)))
    }

    /// Nothing runs: was there really nothing to run, and is everything still there?
    fn check_told(&mut self, why: &str) {
        if self.blocked {
            if !why.contains("can not be read") {
                self.fail(&format!("told ({why}), but it is about reading"));
            }
            return;
        }
        self.check_owed();
        self.check_blame(why);
        if !self.all_data_is_there() {
            self.fail(&format!("told ({why}), and data is gone"));
        }
        let st = self.state();
        let index = |v: &str| (0..SCHEMAS.len()).find(|i| name(*i) == v).unwrap();
        let next = [
            self.config().join("restore-pending.db"),
            self.config().join("engine.db"),
        ];
        let schema = next.iter().find_map(|p| schema_of(p)).unwrap_or(0);
        // Who could run here?
        let able: Vec<String> = self
            .layout()
            .versions()
            .into_iter()
            .filter(|v| {
                newer(v, &name(self.image))
                    && self.whole(v)
                    && !st.is_bad(v)
                    && !crate::disk::is_new(&self.layout(), v)
            })
            .chain([name(self.image)])
            .filter(|v| SCHEMAS[index(v)] >= schema)
            .collect();
        let fine = if why.contains("crashed") {
            true
        } else if why.contains("put back") || why.contains("take the database copy over") {
            st.back.as_ref().is_some_and(|b| {
                Db::read(&self.config().join("backups").join(&b.snapshot)).is_none()
            })
        } else {
            able.is_empty()
        };
        if !fine {
            self.fail(&format!("told ({why}), but {able:?} could run"));
        }
    }

    // ---- what happens ----

    fn publish(&mut self, i: usize, mode: &'static str) {
        let layout = self.layout();
        let dir = layout.partial_dir(&name(i)).unwrap();
        let _ = fs::remove_dir_all(&dir);
        write_release(&dir, &self.sk, &name(i), "0.1.0", &self.script(i, mode));
        store::commit(&layout, &name(i), &self.pk, &name(self.image), platform()).unwrap();
        self.modes.insert(name(i), mode);
    }

    fn act(&self, words: &str) {
        fs::write(self.root().join("act"), words).unwrap();
    }

    /// A download is there and somebody presses the button as soon as the server is up.
    fn press(&mut self, from: &str, i: usize, mode: &'static str) {
        self.from_download = self.layout().versions().contains(&from.to_owned());
        self.publish(i, mode);
        self.copies += 1;
        self.act(&format!(
            "update {} pre-update-{}-20261222-{:06}.db",
            name(i),
            name(i),
            self.copies
        ));
    }

    fn update(&mut self, from: &str, i: usize, mode: &'static str, luck: Luck) -> Now {
        // Rot may have hit the version that runs since the last start.
        let clean = self.whole(from) && luck.uncut() && !luck.full;
        let _ = write!(
            self.story,
            "\nupdate {from} -> {} ({mode}, {luck:?}):",
            name(i)
        );
        self.press(from, i, mode);
        let changed = {
            let own = |v: &str| {
                (0..SCHEMAS.len())
                    .find(|k| name(*k) == v)
                    .map(|k| SCHEMAS[k])
            };
            own(from) != Some(SCHEMAS[i])
        };
        let now = self.server(luck);
        let _ = fs::remove_file(self.root().join("act"));
        if clean {
            let want = match mode {
                // Nothing about the new version is known yet, and nothing speaks against the old one.
                _ if luck.tight || luck.meddle => Some(from.to_owned()),
                "good" => Some(name(i)),
                "loop" if changed => None,
                _ => Some(from.to_owned()),
            };
            match (&now, want) {
                (Now::Runs(v), Some(w)) if *v == w => {}
                (Now::Told(_), None) => {}
                (now, want) => self.fail(&format!("expected {want:?}, got {now:?}")),
            }
        }
        now
    }

    /// `Some`: it was done, and this version has to run next (`None` inside: a cut left it open).
    fn back(&mut self, to: Option<&str>, cut: Option<u32>) -> Option<Option<String>> {
        let o = self.opts();
        let _ = write!(self.story, "\ngo-back {to:?} (cut {cut:?}):");
        let before = self.state();
        let says = match go_back(&o, to, false) {
            Err(e) => e,
            Ok(e) => self.fail(&format!("done without a yes: {e}")),
        };
        if self.state() != before {
            self.fail("a dry run changed the state");
        }
        let _ = write!(self.story, " {says}");
        if !says.contains("To do it, repeat") {
            // Refused: nothing may be different.
            if go_back(&o, to, true).is_ok() || self.state() != before {
                self.fail("refused, and done all the same");
            }
            return None;
        }
        let next = says
            .split("Then version ")
            .nth(1)
            .and_then(|t| t.split_whitespace().next())
            .map(str::to_owned);
        let there = self.layout().versions();
        let copy = says
            .split_whitespace()
            .map(|w| w.trim_end_matches([':', '.']))
            .find(|w| Path::new(w).extension().is_some_and(|e| e == "db") && !w.starts_with('/'))
            .map(str::to_owned);
        // The update that is on its way back already, else the last one; also when it has no result yet.
        let wanted = before
            .back
            .as_ref()
            .map(|b| (b.version.clone(), b.snapshot.clone()))
            .or_else(|| self.latest().map(|(v, c, _)| (v, c)));
        if to.is_none()
            && let (Some(c), Some((v, latest))) = (&copy, &wanted)
            && c != latest
        {
            self.fail(&format!("the last update was {v} from {latest}, not {c}"));
        }
        if says.contains("what people did after it is lost") && before.back.is_none() {
            let now = ["restore-pending.db", "engine.db"];
            let now = now.iter().find_map(|f| Db::read(&self.config().join(f)));
            self.owed.extend(now.map(|db| db.did));
        }
        // Said in advance: these files go.
        let words: Vec<&str> = says.split_whitespace().collect();
        let named: Vec<&str> = words
            .windows(3)
            .filter(|w| w[1] == "is" && w[2].starts_with("deleted"))
            .map(|w| w[0])
            .collect();
        let owed = std::mem::take(&mut self.owed);
        self.owed = owed
            .into_iter()
            .filter(|o| {
                let h = self.holders(o);
                h.is_empty() || h.iter().any(|f| !named.contains(&f.as_str()))
            })
            .collect();
        if let Some(c) = &copy {
            self.may_be(c);
        }
        LEFT.set(cut);
        let r = catch_unwind(AssertUnwindSafe(|| go_back(&o, to, true)));
        LEFT.set(None);
        match r {
            Ok(Ok(_)) => {
                for v in there {
                    if !self.layout().versions().contains(&v)
                        && !says.contains(&format!("{v} is removed"))
                    {
                        self.fail(&format!("{v} was removed without a word"));
                    }
                }
                // Wanted and done.
                if copy.is_some() {
                    self.did.drain(..self.did.len() - 1);
                }
                return Some(next);
            }
            Ok(Err(e)) => self.fail(&format!("it said yes to the dry run, then: {e}")),
            Err(e) if e.is::<Cut>() => {}
            Err(e) => std::panic::resume_unwind(e),
        }
        Some(None)
    }

    /// Goes back and starts again: the version that was promised runs.
    fn back_and_start(&mut self, to: Option<&str>, cut: Option<u32>, luck: Luck) -> Now {
        let promised = self.back(to, cut).flatten();
        let now = self.server(luck);
        if let Some(v) = promised
            && luck.none()
        {
            self.still(&v, &now);
        }
        now
    }

    /// A second container on the same folder while the first one runs.
    fn second(&mut self) {
        let _ = write!(self.story, "\nsecond start:");
        self.act("wait");
        let o = self.opts();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        SAID.with_borrow_mut(Vec::clear);
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let me = &*self;
        let trouble = rt.block_on(async {
            let other = async {
                let from = Instant::now();
                while me.root().join("act").exists() {
                    // The first one may end before it is up (a loop version, or it is told).
                    if from.elapsed() > Duration::from_secs(5) {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                // The launcher looks every 200 ms and notes that it is up.
                tokio::time::sleep(Duration::from_millis(450)).await;
                let was = (me.state(), me.layout().versions().len(), me.fresh());
                let (_tx2, rx2) = tokio::sync::mpsc::channel(8);
                let code = run_with(&o, rx2).await;
                let is = (me.state(), me.layout().versions().len(), me.fresh());
                let _ = tx.send(Signal::TERM).await;
                (code == 0 || was != is).then(|| format!("{code}: {was:?} -> {is:?}"))
            };
            let first = run_with(&o, rx);
            tokio::pin!(first, other);
            tokio::select! {
                t = &mut other => { if !me.root().join("act").exists() { first.await; } t }
                _ = &mut first => None,
            }
        });
        drop(rt);
        self.kill_engine();
        let _ = fs::remove_file(self.root().join("act"));
        if let Some(t) = trouble {
            self.fail(&format!("the second start did something: {t}"));
        }
        self.hear();
    }

    fn backups(&self) -> Vec<String> {
        let mut all: Vec<String> = fs::read_dir(self.config().join("backups"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".db"))
            .collect();
        all.sort();
        all
    }

    /// The disk or the rights of a file, the state or a folder fail for one start.
    fn unreadable(&mut self, v: &str, rng: &mut Rng) -> Now {
        use std::os::unix::fs::PermissionsExt;
        let (root, dir) = (self.layout().root, self.layout().version_dir(v).unwrap());
        let mut all = vec![
            (root.join("state.json"), true),
            (root, true),
            (self.config(), true),
        ];
        for f in [store::BINARY, store::MANIFEST, store::SIGNATURE] {
            all.push((dir.join(f), false));
        }
        all.retain(|(p, _)| p.exists());
        let (path, folder) = rng.pick(&all).unwrap().clone();
        let _ = write!(self.story, "\nunreadable {}:", path.display());
        let whole = self.whole(v);
        let old = fs::metadata(&path).unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
        self.blocked = folder;
        // Its second copy is whole: nobody notices.
        let spare = !folder && self.whole(v);
        let now = catch_unwind(AssertUnwindSafe(|| self.server(Luck::default())));
        // The engine or a repair may have made a new file meanwhile.
        if path.exists() {
            fs::set_permissions(&path, old).unwrap();
        }
        self.blocked = false;
        let now = now.unwrap_or_else(|e| std::panic::resume_unwind(e));
        if spare {
            self.still(v, &now);
        } else if folder && !matches!(now, Now::Told(_)) {
            self.fail(&format!("{now:?} on a folder that can not be read"));
        }
        let now = self.server(Luck::default());
        if whole {
            self.still(v, &now);
        }
        now
    }

    /// The state file lost its content: everything it knew is gone.
    fn forget(&mut self, v: &str) -> Now {
        let _ = write!(self.story, "\nthe state file is damaged:");
        fs::write(self.layout().state_file(), b"{\"bad\": [").unwrap();
        self.handed.clear();
        self.bumps.clear();
        let now = self.server(Luck::default());
        if self.whole(v) {
            self.still(v, &now);
        }
        now
    }

    /// Flips one byte.
    fn rot(&mut self, file: &Path, rng: &mut Rng) {
        let Ok(mut b) = fs::read(file) else { return };
        let _ = write!(self.story, "\nrot {}:", file.display());
        let at = rng.below(b.len());
        b[at] ^= 1;
        // The time stays: a rotten byte is no write.
        let t = fs::metadata(file).unwrap().modified().unwrap();
        fs::write(file, b).unwrap();
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }
}

fn play(seed: u64) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut w = World::new();
    let _ = write!(w.story, "seed {seed}");
    let mut now = w.server(Luck::default());
    for _ in 0..14 {
        let luck = match rng.below(12) {
            10 => Luck {
                tight: true,
                ..Luck::default()
            },
            11 => Luck {
                meddle: true,
                ..Luck::default()
            },
            0..=2 => Luck {
                launcher_cut: Some(u32::try_from(rng.below(40)).unwrap()),
                ..Luck::default()
            },
            3 => Luck {
                engine_cut: Some(u32::try_from(rng.below(14)).unwrap()),
                ..Luck::default()
            },
            4 => Luck {
                full: true,
                launcher_cut: rng.one_in(2).then(|| u32::try_from(rng.below(40)).unwrap()),
                ..Luck::default()
            },
            _ => Luck::default(),
        };
        let runs = match &now {
            Now::Runs(v) => Some(v.clone()),
            Now::Told(_) => None,
        };
        let index = |v: &str| (0..SCHEMAS.len()).find(|i| name(*i) == v).unwrap();
        match (rng.below(27), runs) {
            (23 | 24, Some(v)) => now = w.unreadable(&v, &mut rng),
            (25, Some(v)) => now = w.forget(&v),
            // The wrong copy, then another one.
            (26, _) => {
                for _ in 0..2 {
                    let all = w.backups();
                    if let Some(b) = rng.pick(&all).cloned() {
                        now = w.back_and_start(Some(&b), None, Luck::default());
                    }
                }
            }
            // Cut or stopped somewhere in an update, and the owner goes back at once.
            (20..=22, Some(from)) => {
                let i = index(&from) + 1 + rng.below(2);
                let known = w.state().is_bad(&name(i)) || w.layout().versions().contains(&name(i));
                if i >= SCHEMAS.len() || known {
                    continue;
                }
                let mode = *rng.pick(&["good", "crash", "hang", "loop"]).unwrap();
                let luck = Luck {
                    launcher_cut: Some(u32::try_from(rng.below(30)).unwrap()),
                    ..Luck::default()
                };
                let _ = write!(
                    w.story,
                    "\nhalf of {from} -> {} ({mode}, {luck:?}):",
                    name(i)
                );
                w.press(&from, i, mode);
                let ends = w.start(luck);
                w.count(&ends);
                let _ = write!(w.story, " {ends:?};");
                let _ = fs::remove_file(w.root().join("act"));
                w.hear();
                let cut = rng.one_in(3).then(|| u32::try_from(rng.below(8)).unwrap());
                now = w.back_and_start(None, cut, Luck::default());
            }
            (0..=7, Some(from)) => {
                let i = index(&from) + 1 + rng.below(2);
                let known = w.state().is_bad(&name(i)) || w.layout().versions().contains(&name(i));
                if i >= SCHEMAS.len() || known {
                    continue;
                }
                let mode = match rng.below(20) {
                    0..=9 => "good",
                    10..=12 => "crash",
                    13 => "hang",
                    14..=17 => "loop",
                    18 => "wrong",
                    _ => "late",
                };
                now = w.update(&from, i, mode, luck);
            }
            (8, Some(from)) => {
                let own = SCHEMAS[index(&from)];
                let good: Vec<String> = w
                    .backups()
                    .into_iter()
                    .filter(|b| {
                        Db::read(&w.config().join("backups").join(b))
                            .is_some_and(|d| d.schema <= own)
                    })
                    .collect();
                let Some(b) = rng.pick(&good).cloned() else {
                    continue;
                };
                let _ = write!(w.story, "\nrestore {b} ({luck:?}):");
                w.act(&format!("restore {b}"));
                now = w.server(luck);
                let _ = fs::remove_file(w.root().join("act"));
                // Restored: what came after the copy is lost on purpose from here on.
                now = match now {
                    Now::Runs(_) => w.server(Luck::default()),
                    told => told,
                };
            }
            (9, Some(v)) => {
                w.second();
                now = w.server(Luck::default());
                if w.whole(&v) {
                    w.still(&v, &now);
                }
            }
            (10, Some(_)) => {
                let _ = write!(w.story, "\na crash ({luck:?}):");
                w.act("crash");
                now = w.server(luck);
                let _ = fs::remove_file(w.root().join("act"));
            }
            (8..=10, None) | (11..=13, _) => {
                let cut = rng.one_in(3).then(|| u32::try_from(rng.below(8)).unwrap());
                now = w.back_and_start(None, cut, luck);
            }
            (14, _) => {
                let all = w.backups();
                let Some(b) = rng.pick(&all).cloned() else {
                    continue;
                };
                let cut = rng.one_in(3).then(|| u32::try_from(rng.below(8)).unwrap());
                now = w.back_and_start(Some(&b), cut, luck);
            }
            (15 | 16, _) => {
                let dirs = w.layout().versions();
                if rng.one_in(4) {
                    let all = w.backups();
                    if let Some(b) = rng.pick(&all).cloned() {
                        w.rot(&w.config().join("backups").join(b), &mut rng);
                    }
                } else if let Some(v) = rng.pick(&dirs).cloned() {
                    let mut f = w.layout().version_dir(&v).unwrap();
                    if rng.one_in(3) {
                        f = f.join(store::SPARE);
                    }
                    f = f.join(
                        rng.pick(&[store::BINARY, store::MANIFEST, store::SIGNATURE])
                            .unwrap(),
                    );
                    w.rot(&f, &mut rng);
                }
                if let (true, Now::Runs(v)) = (rng.one_in(2), now.clone()) {
                    let whole = w.whole(&v);
                    now = w.server(luck);
                    if whole && luck.none() {
                        w.still(&v, &now);
                    }
                }
            }
            (17, _) => {
                let _ = write!(w.story, "\nweeks pass:");
                let mut st = w.state();
                if let Some(l) = &mut st.last
                    && w.modes.get(&l.version) != Some(&"loop")
                {
                    l.settled = true;
                    st.save(&w.layout()).unwrap();
                }
                now = w.server(luck);
            }
            (18, _) | (0..=7 | 20..=25, None) => {
                w.image = (w.image + 1 + rng.below(3)).min(SCHEMAS.len() - 1);
                let _ = write!(w.story, "\nimage {} ({luck:?}):", name(w.image));
                now = w.server(luck);
            }
            _ => {
                w.image = w.image.saturating_sub(1 + rng.below(2)).max(1);
                let _ = write!(w.story, "\nimage {} ({luck:?}):", name(w.image));
                now = w.server(luck);
            }
        }
    }
}

/// Runs one sequence; `false` with its story when something was wrong.
fn holds(seed: u64) -> bool {
    match catch_unwind(|| play(seed)) {
        Ok(()) => true,
        Err(_) => {
            eprintln!("MODEL_SEED={seed} repeats this sequence");
            false
        }
    }
}

#[test]
fn whatever_happens_a_server_runs_or_says_why() {
    let number = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<u64>().ok());
    if let Some(seed) = number("MODEL_SEED") {
        assert!(holds(seed));
        return;
    }
    let secs = Duration::from_secs(number("MODEL_SECS").unwrap_or(45));
    // So many failures end the search.
    let most = usize::try_from(number("MODEL_FAILS").unwrap_or(6)).unwrap();
    let base = number("MODEL_BASE").unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_secs() * 1000)
    });
    let (next, bad) = (
        std::sync::atomic::AtomicU64::new(base),
        std::sync::atomic::AtomicUsize::new(0),
    );
    // Each sequence in a process of its own: in one process, the start of an engine in one thread
    // carries the open lock files of the others along for a moment.
    let from = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                use std::sync::atomic::Ordering::SeqCst;
                while from.elapsed() < secs && bad.load(SeqCst) < most {
                    let seed = next.fetch_add(1, SeqCst);
                    let out = std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "model::whatever_happens_a_server_runs_or_says_why",
                        ])
                        .args(["--nocapture"])
                        .env("MODEL_SEED", seed.to_string())
                        .output()
                        .unwrap();
                    if !out.status.success() && bad.fetch_add(1, SeqCst) < most {
                        eprintln!("{}", String::from_utf8_lossy(&out.stderr));
                    }
                }
            });
        }
    });
    let n = next.into_inner() - base;
    eprintln!("{n} sequences from seed {base}");
    assert_eq!(
        bad.into_inner(),
        0,
        "sequences failed; their seeds are above"
    );
}

/// The power goes after every single write of the launcher, then of the engine, during an update
/// and during a go-back; the next starts end as if nothing had happened.
#[test]
fn a_power_cut_after_every_step() {
    let mut points = 0;
    for mode in ["good", "crash", "loop"] {
        for schema_changes in [false, true] {
            for engine in [false, true] {
                for n in 0.. {
                    let mut w = World::new();
                    let from = if schema_changes { 2 } else { 1 };
                    let _ = write!(w.story, "{mode}, engine {engine}, cut after {n}");
                    w.server(Luck::default());
                    if from == 2 {
                        w.update("0.1.0", 2, "good", Luck::default());
                    }
                    let luck = Luck {
                        launcher_cut: (!engine).then_some(n),
                        engine_cut: engine.then_some(n),
                        ..Luck::default()
                    };
                    let now = w.update(&name(from), from + 1, mode, luck);
                    let was_cut = w.story.contains("Cut;");
                    // Whatever people do from now on is never replaced again.
                    match now {
                        Now::Runs(_) => {
                            w.server(Luck::default());
                        }
                        Now::Told(_) => {
                            assert!(w.back(None, None).is_some());
                            assert!(
                                matches!(w.server(Luck::default()), Now::Runs(v) if v == name(from))
                            );
                            w.server(Luck::default());
                        }
                    }
                    if !was_cut {
                        break;
                    }
                    points += 1;
                }
            }
        }
    }
    for n in 0.. {
        let mut w = World::new();
        w.server(Luck::default());
        w.update("0.1.0", 2, "good", Luck::default());
        w.update("0.2.0", 3, "good", Luck::default());
        assert!(w.back(None, Some(n)).is_some());
        // Cut before the record: the update still runs, and the owner asks again.
        if w.server(Luck::default()) != Now::Runs(name(2)) {
            assert!(w.back(None, None).is_some());
            assert_eq!(w.server(Luck::default()), Now::Runs(name(2)));
        }
        w.server(Luck::default());
        // The launcher's own way back, cut as well.
        if n > 30 {
            break;
        }
        points += 1;
    }
    eprintln!("{points} cuts");
    assert!(points > 60, "only {points} cuts");
}
