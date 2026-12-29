//! The launcher: which binary runs, and what happens when a new one does not start.
//!
//! Every decision is made in [`crate::disk`] from what is really there: which versions are intact,
//! which database schema each of them opens, which one the database has. The start, a crash,
//! `go-back` and `go-back --to` ask the same functions. The highest good version in
//! `<config>/updates` that is newer than the image's own binary runs; else the image's. Nothing is
//! started that is known not to open the database, and nothing that could still be the way back is
//! deleted before the version that runs has proven itself.
//!
//! First start ([`run`]): a download carries the mark `new` until it came up once. It is tried only
//! with the database snapshot made right before the update, and must write `updates/ready` within
//! the time limit. When it crashes, gives no sign of life or takes the whole container down with it
//! [`MAX_STARTS`] times, the snapshot is staged for the restore at start, the version is marked bad
//! and the previous binary starts. Once it came up, its snapshot is never put back: what people did
//! since then stays.
//!
//! The first hour after that ([`Opts::settled_after`]) crashes are still counted. After
//! [`MAX_STARTS`] of them an update that left the schema of the database as it was goes, and the
//! version before takes the database over as it is. After a schema change only people can decide
//! (going back loses what they did since): the launcher starts nothing, says so in the log and on
//! the server's port, and `go-back` ([`go_back`]) does it.
//!
//! A rollback is a record in the state (`back`) until an engine came up on the old database: a copy
//! that can not be put back is tried again, and no older version starts before.
//!
//! A version that was in use and does not verify any more is repaired from its second copy before
//! anything else is decided; without one, an older version starts only when it knows the database.
//!
//! One launcher per folder: a second one ends without touching anything.
//!
//! What can not be read is read again, then its second copy runs. Without one an older version runs
//! only when it is known to open the database. When the folder itself can not be read nothing starts:
//! the page says which folder, whose it is and what to do, and the launcher goes on looking.
//!
//! A version is only blamed for its own starts: not while the copy of an earlier version can not be
//! put back, and not for a full disk.
//!
//! Every step survives a power cut. A failed version goes in the order "write the record, move its
//! folder away, stage the snapshot, note that", so a cut in between only repeats a step before any
//! engine ran again.
//!
//! A restart the engine asked for itself (`updates/restart`) starts the choice again; any other
//! exit ends the launcher with the engine's exit code, so Docker's restart policy applies as before.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::process::Signal;
use tokio::process::Child;
use tokio::sync::mpsc::Receiver;

use crate::cut;
use crate::disk::{
    Check, Choice, Disk, Opens, Plan, Why, binary_of, fresh_snapshot, is_new, schema_of, trial_of,
};
use crate::store::{self, Back, Bad, Last, Layout, State, Trial};
use crate::version;

pub use crate::go_back::go_back;

/// What to run and how.
pub struct Opts {
    pub config_dir: PathBuf,
    /// The image's own binary.
    pub image_binary: PathBuf,
    /// Its version (`min_image` of a release is compared with it).
    pub image_version: String,
    /// The database schema the image's binary works with; `None`: not known until it ran once.
    pub image_schema: Option<u32>,
    /// The release key; `None` means no download is ever trusted.
    pub key: Option<[u8; 32]>,
    pub platform: &'static str,
    /// How long a new version has to show it is up.
    pub ready_timeout: Duration,
    /// How long an engine that asked for a restart may take to end.
    pub stop_timeout: Duration,
    /// How long to wait before a version that can not be read is read again.
    pub read_again: Duration,
    /// A version that came up this long ago without a crash is settled.
    pub settled_after: Duration,
    /// Where to say what is wrong while no engine may start; `None`: only the log.
    pub port: Option<u16>,
    /// Full check of a database copy before `go-back` puts it back; `None`: not checked.
    pub check_copy: Option<fn(&Path) -> bool>,
    /// Arguments for the engine (`serve`).
    pub args: Vec<OsString>,
    /// Extra environment for the engine (tests).
    pub env: Vec<(String, String)>,
}

/// A new version that takes the whole container down (or meets a power cut) gets this many starts.
pub const MAX_STARTS: u32 = 3;

/// So often something that can not be read is read again before the launcher goes on without it.
const READS: u32 = 6;

/// The exit code of an engine whose first start failed for a reason that passes (a full disk).
pub const EXIT_POSTPONED: u8 = 75;

/// So often an engine may refuse the staged copy before the launcher waits a while.
const RESTORES: u32 = 3;

/// Deletes what is of no use. What could still be the way back stays until the version that runs has
/// `proven` itself.
fn tidy(layout: &Layout, state: &mut State, plan: &Plan, proven: bool) {
    let mut gone = Vec::new();
    for (v, why) in plan.stale.iter().filter(|(_, w)| proven || !w.waits()) {
        // A mark that can not be read may belong to a version that ran here ([`is_new`] says new).
        if *why == Why::Passed
            && !layout
                .version_dir(v)
                .is_some_and(|d| matches!(d.join(store::NEW).try_exists(), Ok(true)))
        {
            continue;
        }
        // Another start may have changed the folder since the look.
        if layout.version_dir(v).is_some_and(|d| d.exists()) {
            eprintln!("swiftly-launcher: removing update {v} ({})", why.text());
            layout.discard(v);
        }
        gone.push(v);
    }
    if state.good.iter().any(|g| gone.contains(&g)) {
        state.good.retain(|g| !gone.contains(&g));
        let _ = state.save(layout);
    }
}

/// Deletes unfinished downloads and temp files.
fn sweep(layout: &Layout) {
    let Ok(rd) = std::fs::read_dir(&layout.root) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(".partial-") {
            let _ = std::fs::remove_dir_all(e.path());
        } else if name.ends_with(".tmp") {
            let _ = std::fs::remove_file(e.path());
        } else {
            continue;
        }
        cut::step();
    }
}

/// A download waits for the start right after its snapshot. Another version starts now and changes
/// the database, so that snapshot is not the last word any more.
fn disarm(layout: &Layout, plan_for: &str) {
    for v in layout.versions() {
        if v != plan_for
            && is_new(layout, &v)
            && let Some(d) = layout.version_dir(&v)
            && std::fs::remove_file(d.join(store::SNAPSHOT)).is_ok()
        {
            cut::step();
        }
    }
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Stages a snapshot so that the next start swaps it in (`restore-pending.db`, the same file an
/// admin's restore uses). With no room for a copy the backup itself is moved there.
fn stage_snapshot(config_dir: &Path, name: &str) -> std::io::Result<()> {
    let src = config_dir.join("backups").join(name);
    if !std::fs::metadata(&src)?.is_file() {
        return Err(std::io::Error::other("it is not a file"));
    }
    let dst = config_dir.join("restore-pending.db");
    let tmp = config_dir.join("restore-pending.db.partial");
    let copied = cut::room()
        .and_then(|()| std::fs::copy(&src, &tmp))
        .and_then(|_| {
            cut::step();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::File::open(&tmp)?.sync_all()?;
            std::fs::rename(&tmp, &dst)
        });
    if copied.is_err() {
        let _ = std::fs::remove_file(&tmp);
        std::fs::rename(&src, &dst)?;
    }
    cut::step();
    if let Ok(d) = std::fs::File::open(config_dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

fn forward(child: &Child, sig: Signal) {
    if let Some(p) = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .and_then(rustix::process::Pid::from_raw)
        && let Err(e) = rustix::process::kill_process(p, sig)
    {
        eprintln!("swiftly-launcher: can not signal the engine: {e}");
    }
}

/// Ends the child: asks, then kills. False when it is still there (nothing else may open the
/// database then).
async fn end(child: &mut Child) -> bool {
    const PATIENCE: Duration = Duration::from_secs(10);
    forward(child, Signal::TERM);
    if tokio::time::timeout(PATIENCE, child.wait()).await.is_ok() {
        return true;
    }
    let _ = child.start_kill();
    tokio::time::timeout(PATIENCE, child.wait()).await.is_ok()
}

fn code_of(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = status.signal() {
            return 128 + s;
        }
    }
    status.code().unwrap_or(1)
}

/// The binary for a one-off command (`backup`, `admin`): the one the server runs with, because only
/// that one knows the database. Never a version that did not come up yet: it would change the
/// database before its watched first start. Changes nothing, a server may be running.
#[must_use]
pub fn tool_binary(opts: &Opts) -> PathBuf {
    let layout = Layout::new(&opts.config_dir);
    let mut state = State::load(&layout);
    for v in layout.versions() {
        if is_new(&layout, &v) {
            state.mark_bad(&v, "later", 0);
        }
    }
    match Disk::look(&layout, opts, &state) {
        Ok(disk) => binary_of(&layout, opts, &disk, &disk.plan(&state).choice),
        Err(_) => opts.image_binary.clone(),
    }
}

/// Runs the engine until it ends for good; returns the exit code of the launcher.
pub async fn run(opts: &Opts) -> i32 {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        eprintln!("swiftly-launcher: can not listen for signals");
        return 1;
    };
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let pump = tokio::spawn(async move {
        loop {
            let sig = tokio::select! {
                _ = term.recv() => Signal::TERM,
                _ = int.recv() => Signal::INT,
            };
            if tx.send(sig).await.is_err() {
                return;
            }
        }
    });
    let code = run_with(opts, rx).await;
    pump.abort();
    code
}

/// How one engine process ended.
enum End {
    /// By itself or by a stop signal, with this code. `up`: it had said that it is up.
    Exit { code: i32, stopped: bool, up: bool },
    /// It asked for a restart (an update waits).
    Restart,
    /// Its first start failed.
    Failed(&'static str),
    /// It can not be killed.
    Stuck,
}

/// [`run`] with the stop signals from a channel.
pub async fn run_with(opts: &Opts, mut stop: Receiver<Signal>) -> i32 {
    let layout = Layout::new(&opts.config_dir);
    let mut unread = 0;
    // Held as long as the server runs: no second server and no `go-back` on the same folder.
    let _lock = loop {
        match lock(&layout) {
            Lock::Held(f) => break Some(f),
            Lock::Impossible(e) => {
                eprintln!(
                    "swiftly-launcher: /config can not be locked ({e}). Never start two servers on it"
                );
                break None;
            }
            // The old container may still be ending.
            Lock::Busy => {
                eprintln!(
                    "swiftly-launcher: another Swiftly server uses this /config already, this one does not start. Stop the other container first"
                );
                unread += 1;
                if unread >= READS {
                    return 1;
                }
                tokio::select! {
                    Some(_) = stop.recv() => return 0,
                    () = tokio::time::sleep(opts.read_again) => {}
                }
            }
        }
    };
    unread = 0;
    let mut state = loop {
        match State::read(&layout) {
            Ok(s) => break s,
            Err(e) => {
                if let Some(code) = read_later(opts, &mut stop, &mut unread, &e).await {
                    return code;
                }
            }
        }
    };
    unread = 0;
    // New versions that wait for the next container start (their first start can not be recorded).
    let mut later: HashSet<String> = HashSet::new();
    // The version the engine tells people about: it is gone, its database stayed.
    let mut dropped: Option<String> = None;
    let mut restores = 0;
    // Damaged versions are repaired once; without room they run from their second copy.
    let mut repaired: HashSet<String> = HashSet::new();
    // Versions that could not be read again and again, in both copies.
    let mut lost: HashSet<String> = HashSet::new();
    loop {
        if let Some(b) = state.back.clone()
            && let Err(e) = put_back(&layout, opts, &mut state)
        {
            let text = Notice {
                log: format!(
                    "the copy {} can not be put back yet: {e}. When it is damaged: docker compose run --rm swiftly-engine go-back --to <another file in /config/backups>",
                    b.snapshot
                ),
                german: format!(
                    "Die Sicherung {} lässt sich gerade nicht zurücklegen ({e}). Es ist nichts verloren: Sie liegt in /config/backups. Prüfe den freien Speicherplatz und die Rechte von /config. Der Server versucht es von selbst weiter.",
                    b.snapshot
                ),
            };
            match halt(opts, &mut stop, &text, true).await {
                Some(code) => return code,
                None => continue,
            }
        }
        settle(&layout, &mut state);
        let mut disk = match Disk::look(&layout, opts, &state) {
            Ok(d) => d,
            Err(e) => match read_later(opts, &mut stop, &mut unread, &e).await {
                Some(code) => return code,
                None => continue,
            },
        };
        for f in &mut disk.found {
            if f.check == Check::Unreadable && lost.contains(&f.version) {
                f.check = Check::Broken;
            }
        }
        let disk = disk;
        let plan = {
            let mut s = state.clone();
            for v in &later {
                s.mark_bad(v, "later", 0);
            }
            let mut p = disk.plan(&s);
            // Neither is a reason to delete anything.
            p.stale
                .retain(|(v, _)| !later.contains(v) && !lost.contains(v));
            p
        };
        if let Some(v) = &plan.unreadable {
            unread += 1;
            if unread >= READS {
                eprintln!("swiftly-launcher: {v} can not be read, going on without it");
                lost.insert(v.clone());
                continue;
            }
            eprintln!("swiftly-launcher: can not read {v}, looking again");
            tokio::select! {
                Some(_) = stop.recv() => return 0,
                () = tokio::time::sleep(opts.read_again) => continue,
            }
        }
        unread = 0;
        if let Some(t) = state.trying.clone()
            && plan.choice != Choice::Download(t.version.clone())
        {
            if given_up(&layout, opts, &state, &t) {
                // A read error is the disk's fault: it may be tried again.
                let why = if lost.contains(&t.version) {
                    "postponed"
                } else {
                    "refused"
                };
                fail(&layout, &mut state, &t.version, why);
                continue;
            }
            state.trying = None;
            let _ = state.save(&layout);
        }
        // Before anything is judged or tried: also the way back must be whole when it is needed.
        let mut again = false;
        for v in &plan.repair {
            if repaired.insert(v.clone())
                && opts.key.is_some_and(|k| {
                    store::repair(&layout, v, &k, &opts.image_version, opts.platform)
                })
            {
                eprintln!("swiftly-launcher: a damaged file of an update was repaired ({v})");
                again = true;
            }
        }
        if again {
            continue;
        }
        let opens = disk.opens(&plan.choice, &plan.damaged);
        if opens == Opens::No || (opens == Opens::Unknown && !plan.damaged.is_empty()) {
            match halt(opts, &mut stop, &too_old(&disk, &plan, &lost), true).await {
                Some(code) => return code,
                None => {
                    // The disk may answer again.
                    lost.clear();
                    unread = READS - 1;
                    continue;
                }
            }
        }
        if !plan.refused.is_empty() {
            for v in &plan.refused {
                state.mark_bad(v, "refused", now_secs());
            }
            let _ = state.save(&layout);
        }

        let binary = binary_of(&layout, opts, &disk, &plan.choice);
        let version = disk.version_of(&plan.choice).to_owned();
        let first = plan.choice != Choice::Image && is_new(&layout, &version);
        sweep(&layout);
        let proven = match plan.choice {
            Choice::Image => state.schemas.contains_key(&version),
            Choice::Download(_) => !first && young(&mut state, &version).is_none(),
        };
        tidy(&layout, &mut state, &plan, proven);
        if first {
            // Begun before: the database may be changed already, the old version must not get it.
            let begun = trial_of(&layout, &state, &version).is_some();
            let Some(starts) = begin(&layout, opts, &mut state, &version) else {
                eprintln!(
                    "swiftly-launcher: {version} waits: the database was used after its copy was made"
                );
                later.insert(version);
                continue;
            };
            if starts > MAX_STARTS {
                fail(&layout, &mut state, &version, "crashed");
                continue;
            }
            // Without the record a failed start could not be told from a good one later.
            if let Err(e) = state.save(&layout)
                && !begun
            {
                eprintln!("swiftly-launcher: {version} waits, state.json can not be written: {e}");
                state.trying = None;
                later.insert(version);
                continue;
            }
        }
        // An older copy that still has to be put back can stop any version: no start of its own.
        let own = state.back.is_none() || !pending(opts).exists();
        if !first
            && own
            && let Some(l) = young(&mut state, &version)
        {
            // Counted before it starts: a version that takes the container down leaves no word.
            l.starts += 1;
            let (starts, last) = (l.starts, l.clone());
            if starts > MAX_STARTS {
                match give_up(&layout, opts, &disk, &mut state, &last, &mut stop).await {
                    Some(code) => return code,
                    None => dropped = Some(version),
                }
                continue;
            }
            let _ = state.save(&layout);
        }
        if matches!(plan.choice, Choice::Download(_)) && !first {
            let _ = store::make_spare(&layout, &version);
        }
        if stop.try_recv().is_ok() {
            return 0;
        }
        let word = if first { " (first start, watched)" } else { "" };
        eprintln!("swiftly-launcher: starting {version}{word}");
        disarm(&layout, &version);
        let _ = std::fs::remove_file(layout.ready_file());
        cut::step();
        let _ = std::fs::remove_file(layout.restart_file());
        cut::step();
        let told = state.back.clone().or_else(|| {
            dropped.take().map(|version| Back {
                version,
                ..Back::default()
            })
        });
        let end = match spawn(&layout, opts, &binary, &version, first, told.as_ref()).await {
            Ok(child) => watch(&layout, opts, &mut state, &plan, first, child, &mut stop).await,
            Err(e) => {
                eprintln!("swiftly-launcher: {version} can not be started: {e}");
                if first {
                    End::Failed("crashed")
                } else {
                    End::Exit {
                        code: 127,
                        stopped: false,
                        up: false,
                    }
                }
            }
        };
        match end {
            End::Exit { code, stopped, up } => {
                // It could not take the staged copy over: a fresh one, not the failed database.
                if !stopped && code != 0 && state.back.is_some() && pending(opts).exists() {
                    restores += 1;
                    if let Some(b) = &mut state.back {
                        b.staged = false;
                    }
                    if restores < RESTORES {
                        continue;
                    }
                    restores = 0;
                    let text = Notice {
                        log: format!("{version} can not take the database copy over. Check the free space and the rights of /config; it is tried again and nothing is lost"),
                        german: "Die Datenbank von vor dem Update lässt sich gerade nicht zurücklegen. Prüfe den freien Speicherplatz und die Rechte von /config. Es ist nichts verloren, und der Server versucht es von selbst weiter.".into(),
                    };
                    match halt(opts, &mut stop, &text, true).await {
                        Some(code) => return code,
                        None => continue,
                    }
                }
                if own && let Some(l) = young(&mut state, &version) {
                    // Up and ended with 0: it wanted that (a restored backup, a changed setting).
                    // No room is not its fault either.
                    if stopped || (up && code == 0) || code == i32::from(EXIT_POSTPONED) {
                        l.starts = l.starts.saturating_sub(1);
                    } else if l.starts >= MAX_STARTS {
                        let last = l.clone();
                        // Read again: the engine worked with the database meanwhile.
                        let disk = Disk::look(&layout, opts, &state).unwrap_or(disk);
                        match give_up(&layout, opts, &disk, &mut state, &last, &mut stop).await {
                            Some(code) => return code,
                            None => dropped = Some(version),
                        }
                        continue;
                    }
                    let _ = state.save(&layout);
                }
                return code;
            }
            End::Restart => {
                eprintln!("swiftly-launcher: the engine asked for a restart");
                if own && let Some(l) = young(&mut state, &version) {
                    l.starts = l.starts.saturating_sub(1);
                    let _ = state.save(&layout);
                }
            }
            End::Failed(reason) => fail(&layout, &mut state, &version, reason),
            End::Stuck => {
                eprintln!("swiftly-launcher: {version} can not be stopped, ending the container");
                return 1;
            }
        }
    }
}

/// The folder or the state could not be read: waits before the next look. After [`READS`] looks
/// people read what is wrong, until it is readable; `Some` only for a stop signal.
async fn read_later(
    opts: &Opts,
    stop: &mut Receiver<Signal>,
    unread: &mut u32,
    e: &std::io::Error,
) -> Option<i32> {
    *unread += 1;
    if *unread >= READS {
        return halt(opts, stop, &closed(&opts.config_dir, e), true).await;
    }
    eprintln!("swiftly-launcher: the settings folder can not be read ({e}), looking again");
    tokio::select! {
        Some(_) = stop.recv() => Some(0),
        () = tokio::time::sleep(opts.read_again) => None,
    }
}

/// What people read while no engine may start.
pub(crate) struct Notice {
    pub(crate) log: String,
    german: String,
}

/// Which part of the settings folder can not be read, whose it is, and what to do.
pub(crate) fn closed(config_dir: &Path, e: &std::io::Error) -> Notice {
    use std::os::unix::fs::MetadataExt;
    let updates = config_dir.join("updates");
    let state = updates.join("state.json");
    let shut = |p: &Path, r: std::io::Result<()>| {
        r.err()
            .filter(|e| e.kind() != std::io::ErrorKind::NotFound)
            .map(|e| (p.to_owned(), e.to_string(), e.kind()))
    };
    let folder = |p: &Path| shut(p, std::fs::read_dir(p).map(drop));
    let (path, why, kind) = folder(config_dir)
        .or_else(|| folder(&updates))
        .or_else(|| shut(&state, std::fs::read(&state).map(drop)))
        // Readable again, or something inside: what the caller saw.
        .unwrap_or_else(|| (updates.clone(), e.to_string(), e.kind()));
    let at = path.display();
    if kind != std::io::ErrorKind::PermissionDenied {
        let (own_log, own_german) = if path == state {
            (
                " If only this file stays like that, rename it: it holds none of your data.",
                " Bleibt nur diese Datei so, benenne sie um: Deine Daten stehen nicht darin.",
            )
        } else {
            ("", "")
        };
        return Notice {
            log: format!(
                "{at} can not be read: {why}. Check the disk it is on and the free space, then the log of the host.{own_log} Nothing was changed; the server starts by itself as soon as it can read it"
            ),
            german: format!(
                "{at} lässt sich nicht lesen ({why}). Prüfe die Festplatte, auf der der Ordner liegt.{own_german} Es wurde nichts verändert. Sobald es wieder geht, startet der Server von selbst."
            ),
        };
    }
    let me = format!(
        "{}:{}",
        rustix::process::geteuid().as_raw(),
        rustix::process::getegid().as_raw()
    );
    // Whose it is can be asked without the right to read it, unless the folder above is shut too.
    let owner = std::fs::metadata(&path)
        .map(|m| format!("{}:{}", m.uid(), m.gid()))
        .ok();
    let (is_log, is_german, other) = match &owner {
        Some(o) if *o != me => (
            format!("belongs to user {o}"),
            format!("gehört dem Benutzer {o}"),
            o.clone(),
        ),
        _ => (
            "does not allow it".to_owned(),
            "erlaubt es nicht".to_owned(),
            me.clone(),
        ),
    };
    Notice {
        log: format!(
            "{at} can not be read: it {is_log}, the server runs as {me}. Either run the server as {other} (PUID/PGID, or `user:` in Compose), or give the folder you mount at /config to it: chown -R {me} <that folder>, chmod -R u+rwX <that folder>. Nothing was changed; the server starts by itself as soon as it can read it"
        ),
        german: format!(
            "Der Server darf {at} nicht lesen: Es {is_german}, der Server läuft als {me}. Du kannst\n1. den Server als {other} laufen lassen (PUID/PGID oder `user:` in der Compose-Datei),\n2. oder ihm den Ordner geben, den du als /config einbindest: chown -R {me} <Ordner>, dann chmod -R u+rwX <Ordner>.\nEs wurde nichts verändert. Sobald der Server ihn lesen darf, startet er von selbst."
        ),
    }
}

/// Starts nothing and says why, in the log and on the server's port, until a stop signal (`Some`)
/// or, with `retry`, until it is time to try again.
async fn halt(
    opts: &Opts,
    stop: &mut Receiver<Signal>,
    notice: &Notice,
    retry: bool,
) -> Option<i32> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    eprintln!("swiftly-launcher: no server is started: {}", notice.log);
    cut::said(&notice.log);
    let body = format!(
        "Swiftly läuft gerade nicht.\n\n{}\n\nThe server is not running: {}\n",
        notice.german, notice.log
    );
    let page = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nRetry-After: 60\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let say = async {
        let listener = match opts.port {
            Some(p) => tokio::net::TcpListener::bind(("0.0.0.0", p)).await.ok(),
            None => None,
        };
        let Some(listener) = listener else {
            return std::future::pending::<()>().await;
        };
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            // One at a time and short: this page has no other job.
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let mut head = [0u8; 4096];
                let _ = s.read(&mut head).await;
                let _ = s.write_all(page.as_bytes()).await;
                let _ = s.shutdown().await;
            })
            .await;
        }
    };
    let again = async {
        if retry {
            tokio::time::sleep(opts.read_again * 6).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        Some(_) = stop.recv() => Some(0),
        () = again => None,
        () = say => None,
    }
}

/// The record of the last update while `version` is it and has not run long enough yet.
fn young<'a>(state: &'a mut State, version: &str) -> Option<&'a mut Last> {
    state
        .last
        .as_mut()
        .filter(|l| l.version == version && !l.settled)
}

/// An update came up and crashed again and again. `None`: it is gone, the version before may start.
/// That needs one that takes the database over as it is.
async fn give_up(
    layout: &Layout,
    opts: &Opts,
    disk: &Disk,
    state: &mut State,
    last: &Last,
    stop: &mut Receiver<Signal>,
) -> Option<i32> {
    let v = &last.version;
    let without = std::slice::from_ref(v);
    let takes_over = disk
        .heir(state, without)
        .is_some_and(|h| !last.changed || disk.opens(&h, without) == Opens::Yes);
    if takes_over {
        eprintln!(
            "swiftly-launcher: {v} crashed {MAX_STARTS} times after it came up, going back; the database stays as it is"
        );
        state.last = None;
        state.mark_bad(v, "crashed", now_secs());
        let _ = state.save(layout);
        layout.discard(v);
        return None;
    }
    // One more try whenever somebody starts the container.
    if let Some(l) = young(state, v) {
        l.starts = MAX_STARTS - 1;
    }
    let _ = state.save(layout);
    let text = Notice {
        log: format!(
            "{v} crashed {MAX_STARTS} times. It changed the database, so going back to the version before loses what people did since the update. Restart the container to try {v} again, get the newest image, or go back: docker compose stop, then docker compose run --rm swiftly-engine go-back"
        ),
        german: format!(
            "Version {v} ist mehrmals abgestürzt. Sie hat die Datenbank schon umgebaut, deshalb geht der Server nicht von selbst zurück: Dabei ginge verloren, was seit dem Update geschehen ist. Du kannst\n1. den Container neu starten und es noch einmal versuchen,\n2. das neueste Image holen: docker compose pull, dann docker compose up -d,\n3. zurückgehen: docker compose stop, dann docker compose run --rm swiftly-engine go-back"
        ),
    };
    halt(opts, stop, &text, false).await.or(Some(0))
}

fn pending(opts: &Opts) -> PathBuf {
    opts.config_dir.join("restore-pending.db")
}

/// Stages the copy of an unfinished rollback. The record says so before any engine starts: when the
/// staged file is gone later, an engine has taken it over.
fn put_back(layout: &Layout, opts: &Opts, state: &mut State) -> std::io::Result<()> {
    let Some(b) = state.back.clone() else {
        return Ok(());
    };
    if b.staged {
        return Ok(());
    }
    // The record first: without it a cut now would forget the rollback. On a full disk the program
    // files of the failed version make room for it; the folder stays until the record is safe.
    if state.save(layout).is_err() {
        if let Some(d) = layout.version_dir(&b.version) {
            let _ = std::fs::remove_dir_all(d.join(store::SPARE));
            cut::step();
            let _ = std::fs::remove_file(d.join(store::BINARY));
            cut::step();
        }
        state.save(layout)?;
    }
    layout.discard(&b.version);
    // Without its source the staged file is the only copy (it was moved there).
    if opts.config_dir.join("backups").join(&b.snapshot).exists() || !pending(opts).is_file() {
        stage_snapshot(&opts.config_dir, &b.snapshot)?;
    }
    if let Some(b) = &mut state.back {
        b.staged = true;
    }
    if let Err(e) = state.save(layout) {
        if let Some(b) = &mut state.back {
            b.staged = false;
        }
        return Err(e);
    }
    eprintln!(
        "swiftly-launcher: the database snapshot {} is put back",
        b.snapshot
    );
    Ok(())
}

/// The lock on the folder.
pub(crate) enum Lock {
    Held(std::fs::File),
    /// Another launcher has it.
    Busy,
    /// This folder can not be locked at all (some network shares, no rights).
    Impossible(std::io::Error),
}

pub(crate) fn lock(layout: &Layout) -> Lock {
    let made = std::fs::create_dir_all(&layout.root)
        .and_then(|()| std::fs::File::create(layout.lock_file()));
    let f = match made {
        Ok(f) => f,
        Err(e) => return Lock::Impossible(e),
    };
    match f.try_lock() {
        Ok(()) => Lock::Held(f),
        Err(std::fs::TryLockError::WouldBlock) => Lock::Busy,
        Err(std::fs::TryLockError::Error(e)) => Lock::Impossible(e),
    }
}

/// Nothing here opens the database: what people read.
fn too_old(disk: &Disk, plan: &Plan, lost: &HashSet<String>) -> Notice {
    let next = disk.version_of(&plan.choice);
    if let Some(d) = plan.damaged.first().filter(|d| lost.contains(*d)) {
        return Notice {
            log: format!(
                "the files of {d} can not be read and {next} may not know its database. Check the disk and the rights of /config/updates, or get the newest image (docker compose pull, docker compose up -d); nothing is lost"
            ),
            german: format!(
                "Die Programmdatei von Version {d} lässt sich nicht lesen, und die ältere Version {next} kennt die Datenbank vielleicht nicht. Prüfe die Festplatte und die Rechte von /config/updates, oder hole das neueste Image: docker compose pull, dann docker compose up -d. Deine Daten sind unberührt."
            ),
        };
    }
    if let Some(d) = plan.damaged.first() {
        return Notice {
            log: format!(
                "the files of {d} are damaged and {next} may not know its database. Get the newest image (docker compose pull, docker compose up -d); nothing is lost"
            ),
            german: format!(
                "Die Programmdatei von Version {d} ist beschädigt, und die ältere Version {next} kennt die Datenbank vielleicht nicht. Hole das neueste Image: docker compose pull, dann docker compose up -d. Deine Daten sind unberührt."
            ),
        };
    }
    Notice {
        log: format!(
            "the database was made by a newer version than {next}. Get the newest image (docker compose pull, docker compose up -d), or put an older copy back: docker compose run --rm swiftly-engine go-back --to <file in /config/backups>; nothing is lost"
        ),
        german: format!(
            "Die Datenbank stammt von einer neueren Version als {next}. Hole das neueste Image: docker compose pull, dann docker compose up -d. Deine Daten sind unberührt."
        ),
    }
}

/// The version was being tried and is not the choice any more: must the snapshot go back? Not when
/// it came up, when its folder is gone (then the snapshot was staged already), or when a newer
/// image carries on with the database.
fn given_up(layout: &Layout, opts: &Opts, state: &State, t: &Trial) -> bool {
    layout.version_dir(&t.version).is_some_and(|d| d.exists())
        && is_new(layout, &t.version)
        && trial_of(layout, state, &t.version).is_some()
        && version::newer(&t.version, &opts.image_version)
}

/// A new version wrote `ready`, but the launcher was cut off before it could note that.
pub(crate) fn unnoted(layout: &Layout, state: &State) -> Option<(String, Option<u32>)> {
    let says = std::fs::read_to_string(layout.ready_file()).ok()?;
    let (v, schema) = said(&says);
    let v = v.filter(|v| is_new(layout, v))?;
    state.back.is_none().then_some((v, schema))
}

pub(crate) fn settle(layout: &Layout, state: &mut State) {
    if let Some((v, schema)) = unnoted(layout, state) {
        came_up(layout, state, &v, schema);
    }
}

/// The words of the ready file: version and schema number.
fn said(text: &str) -> (Option<String>, Option<u32>) {
    let mut w = text.split_whitespace();
    let v = w.next().and_then(version::parse).map(|v| v.to_string());
    (v, w.next().and_then(|s| s.parse().ok()))
}

/// Notes what a version that is up says, and that a rollback has arrived.
fn note_up(layout: &Layout, opts: &Opts, state: &mut State, v: &str, schema: Option<u32>) {
    let before = state.clone();
    if let Some(s) = schema {
        state.schemas.insert(v.to_owned(), s);
    }
    if state.back.is_some() && !pending(opts).exists() {
        state.back = None;
    }
    if *state != before
        && let Err(e) = state.save(layout)
    {
        eprintln!("swiftly-launcher: can not write state.json: {e}");
    }
}

/// The record of a version that came up.
pub(crate) fn up_state(layout: &Layout, state: &mut State, v: &str, schema: Option<u32>) {
    if let Some(snapshot) = trial_of(layout, state, v).map(|t| t.snapshot.clone()) {
        let copy = layout.root.with_file_name("backups").join(&snapshot);
        // Not known counts as changed: then nobody but the administrator decides.
        let same = schema.is_some() && schema == schema_of(&copy);
        state.last = Some(Last {
            version: v.to_owned(),
            snapshot,
            changed: !same,
            starts: 1,
            settled: false,
        });
    }
    if let Some(s) = schema {
        state.schemas.insert(v.to_owned(), s);
    }
    state.mark_good(v);
    state.trying = None;
    state.postponed = None;
}

/// Notes that a version came up. The record goes first, then the marks in its folder: whatever is
/// cut off in between, the next start does the rest, because the ready file still says it. On a
/// full disk the marks go all the same: from here on its snapshot is never put back.
fn came_up(layout: &Layout, state: &mut State, v: &str, schema: Option<u32>) {
    up_state(layout, state, v, schema);
    if let Err(e) = state.save(layout) {
        eprintln!("swiftly-launcher: can not write state.json: {e}");
    }
    if let Some(d) = layout.version_dir(v) {
        let _ = std::fs::remove_file(d.join(store::NEW));
        cut::step();
        let _ = std::fs::remove_file(d.join(store::SNAPSHOT));
        cut::step();
        if let Ok(d) = std::fs::File::open(d) {
            let _ = d.sync_all();
        }
    }
    // Without room for it the version runs all the same.
    let _ = store::make_spare(layout, v);
}

/// Counts a first start; returns which one this is. `None`: its copy is not the last word any more
/// (another program just used the database), so it may not start.
fn begin(layout: &Layout, opts: &Opts, state: &mut State, v: &str) -> Option<u32> {
    if trial_of(layout, state, v).is_some()
        && let Some(t) = state.trying.as_mut()
    {
        t.starts += 1;
        return Some(t.starts);
    }
    cut::between();
    state.trying = Some(Trial {
        version: v.to_owned(),
        snapshot: fresh_snapshot(layout, &opts.config_dir, v)?,
        starts: 1,
    });
    Some(1)
}

async fn spawn(
    layout: &Layout,
    opts: &Opts,
    binary: &Path,
    version: &str,
    first: bool,
    back: Option<&Back>,
) -> std::io::Result<Child> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(&opts.args)
        .env("SWIFTLY_LAUNCHER", "1")
        .env("SWIFTLY_IMAGE_VERSION", &opts.image_version)
        .env("SWIFTLY_READY_FILE", layout.ready_file())
        .env_remove("SWIFTLY_ROLLED_BACK")
        .env_remove("SWIFTLY_GONE_BACK")
        .env_remove("SWIFTLY_DATABASE_UNUSED")
        .env_remove("SWIFTLY_FIRST_START")
        .envs(opts.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .kill_on_drop(false);
    if first {
        // The engine ends instead of staying up broken, and when this is not its own number.
        cmd.env("SWIFTLY_FIRST_START", version);
    }
    if let Some(b) = back {
        cmd.env("SWIFTLY_ROLLED_BACK", &b.version);
        // Not a failure: the administrator wanted it.
        if b.chosen {
            cmd.env("SWIFTLY_GONE_BACK", "1");
        }
        // What is replaced holds nothing people did.
        if b.unused {
            cmd.env("SWIFTLY_DATABASE_UNUSED", "1");
        }
    }
    let mut tries = 0;
    loop {
        match cmd.spawn() {
            // Another process still holds the fresh file open for a moment.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            r => return r,
        }
    }
}

/// Follows one engine process to its end.
async fn watch(
    layout: &Layout,
    opts: &Opts,
    state: &mut State,
    plan: &Plan,
    mut first: bool,
    mut child: Child,
    stop: &mut Receiver<Signal>,
) -> End {
    let version = match &plan.choice {
        Choice::Image => &opts.image_version,
        Choice::Download(v) => v,
    };
    let mut stopped = false;
    let mut up_since: Option<tokio::time::Instant> = None;
    let deadline = tokio::time::Instant::now() + opts.ready_timeout;
    // The last sign of life of an engine that leaves (it touches the restart file while it copies
    // the database), and when we saw it.
    let mut leaving: Option<(SystemTime, tokio::time::Instant)> = None;
    let mut poll = tokio::time::interval(Duration::from_millis(200));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let ended = tokio::select! {
            st = child.wait() => Some(st.map_or(1, code_of)),
            _ = poll.tick() => None,
            sig = stop.recv(), if !stop.is_closed() => {
                if let Some(sig) = sig {
                    stopped = true;
                    forward(&child, sig);
                }
                None
            }
        };
        // Also after the end: it may have come up and stopped between two looks.
        if up_since.is_none() && layout.ready_file().is_file() {
            up_since = Some(tokio::time::Instant::now());
            // An empty file is a full disk, not another version.
            let says = std::fs::read_to_string(layout.ready_file()).unwrap_or_default();
            let (name, schema) = said(&says);
            if first && name.is_some() && name != version::parse(version).map(|v| v.to_string()) {
                eprintln!("swiftly-launcher: {version} calls itself {}", says.trim());
                return if ended.is_some() || end(&mut child).await {
                    End::Failed("wrong_version")
                } else {
                    End::Stuck
                };
            }
            if first {
                eprintln!("swiftly-launcher: {version} is up");
                came_up(layout, state, version, schema);
                first = false;
            } else {
                note_up(layout, opts, state, version, schema);
            }
            if plan.choice == Choice::Image {
                tidy(layout, state, plan, true);
            }
        }
        if up_since.is_some_and(|t| t.elapsed() >= opts.settled_after)
            && let Some(l) = young(state, version)
        {
            l.settled = true;
            l.starts = 0;
            let _ = state.save(layout);
            tidy(layout, state, plan, true);
        }
        if let Some(code) = ended {
            if first && !stopped {
                return End::Failed(if code == i32::from(EXIT_POSTPONED) {
                    "postponed"
                } else {
                    "crashed"
                });
            }
            if first && let Some(t) = &mut state.trying {
                // Stopped from outside while it was starting: neither good nor bad.
                t.starts = t.starts.saturating_sub(1);
                let _ = state.save(layout);
            }
            return if !stopped && layout.restart_file().is_file() {
                End::Restart
            } else {
                End::Exit {
                    code,
                    stopped,
                    up: up_since.is_some(),
                }
            };
        }
        let now = tokio::time::Instant::now();
        if first && !stopped && now >= deadline {
            return if end(&mut child).await {
                End::Failed("not_ready")
            } else {
                End::Stuck
            };
        }
        // It asked for a restart and does not end: the update must not wait forever.
        if !first
            && !stopped
            && let Ok(touched) = std::fs::metadata(layout.restart_file()).and_then(|m| m.modified())
        {
            let since = match leaving {
                Some((t, since)) if t == touched => since,
                _ => now,
            };
            leaving = Some((touched, since));
            if now >= since + opts.stop_timeout {
                eprintln!("swiftly-launcher: {version} does not end by itself, stopping it");
                return if end(&mut child).await {
                    End::Restart
                } else {
                    End::Stuck
                };
            }
        }
    }
}

/// A new version failed. The record comes first; [`put_back`] does the rest before anything else
/// starts, as often as it takes.
fn fail(layout: &Layout, state: &mut State, version: &str, reason: &str) {
    eprintln!("swiftly-launcher: {version} failed ({reason}), going back");
    let snapshot = state
        .trying
        .take()
        .filter(|t| t.version == version)
        .map(|t| t.snapshot)
        .unwrap_or_default();
    state.back = Some(Back {
        version: version.to_owned(),
        snapshot,
        unused: true,
        ..Back::default()
    });
    if reason == "postponed" {
        state.good.retain(|g| g != version);
        state.postponed = Some(Bad {
            version: version.to_owned(),
            reason: reason.to_owned(),
            at: now_secs(),
        });
    } else {
        state.mark_bad(version, reason, now_secs());
    }
    if let Err(e) = state.save(layout) {
        eprintln!("swiftly-launcher: can not write state.json: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{Found, choose};

    /// A version that ran here and whose mark can not be read right now looks like a download that
    /// never had its turn. It is the way back and must stay.
    #[cfg(unix)]
    #[test]
    fn a_version_whose_mark_can_not_be_read_is_not_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path());
        let dir = |v: &str| layout.version_dir(v).unwrap();
        for v in ["0.2.0", "0.3.0", "0.4.0"] {
            std::fs::create_dir_all(dir(v)).unwrap();
        }
        // A link to itself: asking for it gives an error that is not "not there".
        std::os::unix::fs::symlink(dir("0.2.0").join(store::NEW), dir("0.2.0").join(store::NEW))
            .unwrap();
        std::fs::write(dir("0.3.0").join(store::NEW), b"").unwrap();
        let found: Vec<Found> = ["0.2.0", "0.3.0", "0.4.0"]
            .map(|v| Found {
                version: v.into(),
                check: Check::Ok,
                new: is_new(&layout, v),
                armed: false,
                again: None,
            })
            .into();
        let mut state = State {
            good: vec!["0.2.0".into(), "0.4.0".into()],
            ..State::default()
        };
        let plan = choose("0.1.0", &found, &state);
        assert_eq!(plan.choice, Choice::Download("0.4.0".into()));
        tidy(&layout, &mut state, &plan, true);
        assert!(dir("0.2.0").exists(), "the way back is gone");
        assert_eq!(state.good, ["0.2.0", "0.4.0"]);
        assert!(!dir("0.3.0").exists(), "it was passed over");
        assert!(dir("0.4.0").exists());
    }
}
