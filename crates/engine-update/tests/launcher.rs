//! The launcher against shell scripts that play the engine: a good update, a crash, no sign of
//! life, a rollback to the previous download, a newer image, a wrong signature, a requested restart.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signer, SigningKey};
use engine_update::launcher::{Opts, go_back, run, run_with, tool_binary};
use engine_update::manifest::{Asset, Manifest, hex, platform, sha256_hex};
use engine_update::store::{self, Layout, State};

struct World {
    tmp: tempfile::TempDir,
    sk: SigningKey,
    pk: [u8; 32],
}

fn world() -> World {
    let sk = SigningKey::from_bytes(&[21u8; 32]);
    let pk = sk.verifying_key().to_bytes();
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("config/backups")).unwrap();
    World { tmp, sk, pk }
}

impl World {
    fn config(&self) -> PathBuf {
        self.tmp.path().join("config")
    }
    fn log(&self) -> PathBuf {
        self.tmp.path().join("log")
    }
    fn layout(&self) -> Layout {
        Layout::new(&self.config())
    }

    /// A script that plays an engine: it logs its name, then runs `body`.
    fn script(&self, name: &str, body: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho {name} >> \"$LOG\"\n{body}\n").into_bytes()
    }

    fn image_binary(&self, body: &str) -> PathBuf {
        let p = self.tmp.path().join("image-engine");
        write_exec(&p, &self.script("image", body));
        p
    }

    /// A download of the engine, ready for its first start: marked new, with its snapshot.
    fn update(&self, version: &str, signer: &SigningKey, binary: &[u8]) {
        self.install(version, signer, binary);
        let dir = self.layout().version_dir(version).unwrap();
        fs::write(dir.join(store::NEW), b"").unwrap();
        let snap = format!("pre-update-{version}.db");
        fs::write(self.config().join("engine.db"), b"live").unwrap();
        fs::write(self.config().join("backups").join(&snap), SNAP).unwrap();
        fs::write(dir.join(store::SNAPSHOT), snap).unwrap();
    }

    /// The state after `starts` first starts of 0.2.0 without a result.
    fn trying(&self, starts: u32) {
        let st = State {
            trying: Some(store::Trial {
                version: "0.2.0".into(),
                snapshot: "pre-update-0.2.0.db".into(),
                starts,
            }),
            ..State::default()
        };
        st.save(&self.layout()).unwrap();
    }

    fn pending(&self) -> Option<Vec<u8>> {
        fs::read(self.config().join("restore-pending.db")).ok()
    }

    fn set_mtime(&self, file: &str, secs_ahead: u64) {
        let f = fs::File::options()
            .write(true)
            .open(self.config().join(file))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(secs_ahead))
            .unwrap();
    }

    /// Installs a release that ran before (signed by `signer`).
    fn install(&self, version: &str, signer: &SigningKey, binary: &[u8]) {
        let dir = self.layout().version_dir(version).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let m = Manifest {
            schema: 1,
            product: engine_update::manifest::PRODUCT.into(),
            version: version.into(),
            min_image: "0.1.0".into(),
            assets: BTreeMap::from([(
                platform().to_owned(),
                Asset {
                    name: store::BINARY.into(),
                    sha256: sha256_hex(binary),
                    size: binary.len() as u64,
                },
            )]),
        };
        let bytes = serde_json::to_vec(&m).unwrap();
        fs::write(dir.join(store::MANIFEST), &bytes).unwrap();
        fs::write(
            dir.join(store::SIGNATURE),
            hex(&signer.sign(&bytes).to_bytes()),
        )
        .unwrap();
        write_exec(&dir.join(store::BINARY), binary);
    }

    fn opts(&self, image_binary: PathBuf, image_version: &str) -> Opts {
        Opts {
            config_dir: self.config(),
            image_binary,
            image_version: image_version.into(),
            image_schema: None,
            key: Some(self.pk),
            platform: platform(),
            ready_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_millis(500),
            read_again: Duration::from_millis(300),
            settled_after: Duration::from_secs(60),
            port: None,
            check_copy: None,
            args: vec!["serve".into()],
            env: vec![("LOG".into(), self.log().display().to_string())],
        }
    }

    fn ran(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn write_exec(path: &Path, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

const SNAP: &[u8] = b"the old database";
const UP: &str = "echo up > \"$SWIFTLY_READY_FILE\"";

#[tokio::test]
async fn a_good_new_version_runs_and_is_remembered() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    let code = run(&w.opts(w.image_binary(""), "0.1.0")).await;
    assert_eq!(code, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
    let st = State::load(&w.layout());
    assert!(st.is_good("0.2.0") && st.bad.is_empty() && st.trying.is_none());
    // Nothing is left that could ever put the old database back.
    let dir = w.layout().version_dir("0.2.0").unwrap();
    assert!(!dir.join(store::NEW).exists() && !dir.join(store::SNAPSHOT).exists());
    assert!(w.pending().is_none());
}

#[tokio::test]
async fn a_crashing_version_is_marked_bad_the_database_is_put_back_and_the_image_runs() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 3"));
    let code = run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await;
    assert_eq!(code, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "image"]);
    let st = State::load(&w.layout());
    assert!(st.is_bad("0.2.0"));
    assert_eq!(st.bad[0].reason, "crashed");
    assert_eq!(
        fs::read(w.config().join("restore-pending.db")).unwrap(),
        b"the old database"
    );
    assert!(
        w.layout().versions().is_empty(),
        "the bad download is removed"
    );
}

#[tokio::test]
async fn a_version_that_never_says_it_is_up_is_stopped_and_rolled_back() {
    let w = world();
    let pidfile = w.tmp.path().join("pid");
    let hang = format!("echo $$ > {}\nexec sleep 30", pidfile.display());
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", &hang));
    let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
    o.ready_timeout = Duration::from_millis(800);
    let started = std::time::Instant::now();
    assert_eq!(run(&o).await, 0);
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(w.ran(), vec!["v0.2.0", "image"]);
    assert_eq!(State::load(&w.layout()).bad[0].reason, "not_ready");
    // The hanging process is gone.
    let pid = fs::read_to_string(&pidfile).unwrap();
    let gone = !Path::new(&format!("/proc/{}", pid.trim())).exists();
    assert!(gone || cfg!(not(target_os = "linux")));
}

#[tokio::test]
async fn a_failed_newest_goes_back_to_the_previous_download_not_the_image() {
    let w = world();
    w.install("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    w.update("0.3.0", &w.sk, &w.script("v0.3.0", "exit 1"));
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["v0.3.0", "v0.2.0"]);
    let st = State::load(&w.layout());
    assert!(st.is_bad("0.3.0") && !st.is_bad("0.2.0"));
    assert_eq!(w.pending().unwrap(), SNAP);
}

#[tokio::test]
async fn a_newer_image_beats_an_older_download() {
    let w = world();
    w.install("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    // An image that does not come up here: the download may still be the way back to its database.
    assert_eq!(run(&w.opts(w.image_binary("exit 1"), "0.3.0")).await, 1);
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    assert_eq!(run(&w.opts(w.image_binary(UP), "0.3.0")).await, 0);
    assert_eq!(w.ran(), vec!["image", "image"]);
    assert!(
        w.layout().versions().is_empty(),
        "the useless download is cleaned"
    );
}

#[tokio::test]
async fn a_wrong_signature_or_a_changed_file_is_never_started() {
    let w = world();
    let other = SigningKey::from_bytes(&[22u8; 32]);
    w.update("0.2.0", &other, &w.script("evil", UP));
    w.update("0.3.0", &w.sk, &w.script("v0.3.0", UP));
    // The binary of 0.3.0 changed after it was signed.
    write_exec(
        &w.layout().version_dir("0.3.0").unwrap().join(store::BINARY),
        &w.script("tampered", UP),
    );
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
    assert!(w.layout().versions().is_empty());
}

#[tokio::test]
async fn no_key_means_no_download_is_trusted() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
    o.key = None;
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
}

#[tokio::test]
async fn a_restart_the_engine_asked_for_starts_the_choice_again() {
    let w = world();
    let flag = w.tmp.path().join("flag");
    let body = format!(
        "{UP}\nif [ ! -e {f} ]; then touch {f}; echo 0.2.0 > \"{r}\"; fi",
        f = flag.display(),
        r = w.layout().restart_file().display()
    );
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", &body));
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "v0.2.0"]);
}

#[tokio::test]
async fn an_exit_that_nobody_asked_for_ends_the_launcher_with_its_code() {
    let w = world();
    assert_eq!(run(&w.opts(w.image_binary("exit 7"), "0.1.0")).await, 7);
}

/// After a good start the version is trusted: a later crash is the container's business, and what
/// was written since the update stays.
#[tokio::test]
async fn a_crash_after_a_good_start_never_puts_the_old_database_back() {
    let w = world();
    w.update(
        "0.2.0",
        &w.sk,
        &w.script("v0.2.0", &format!("{UP}\nsleep 1\nexit 9")),
    );
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    assert_eq!(run(&o).await, 9);
    // The container starts again.
    assert_eq!(run(&o).await, 9);
    assert_eq!(w.ran(), vec!["v0.2.0", "v0.2.0"]);
    assert!(w.pending().is_none() && State::load(&w.layout()).bad.is_empty());
    // Even with the state file gone.
    fs::remove_file(w.layout().state_file()).unwrap();
    assert_eq!(run(&o).await, 9);
    assert!(w.pending().is_none());
}

/// It came up and ended between two looks, or the launcher was cut off right after: still good.
#[tokio::test]
async fn a_start_the_launcher_could_not_note_counts_as_good_at_the_next_start() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 1"));
    w.trying(1);
    fs::write(w.layout().ready_file(), b"0.2.0").unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 1);
    assert!(w.pending().is_none());
    assert!(State::load(&w.layout()).is_good("0.2.0"));
}

/// Downloaded, but no snapshot, or people used the server long after it: the old version runs and
/// the download waits for the next press.
#[tokio::test]
async fn a_download_without_a_fresh_snapshot_waits() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    w.set_mtime("engine.db", 3600);
    assert_eq!(run(&o).await, 0);
    let marker = w
        .layout()
        .version_dir("0.2.0")
        .unwrap()
        .join(store::SNAPSHOT);
    // The old version ran: that snapshot is not the last word any more, whatever the clock says.
    assert!(!marker.exists());
    fs::write(w.config().join("engine.db"), b"live").unwrap();
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["image", "image"]);
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    // The next press makes a new one.
    fs::write(&marker, "pre-update-0.2.0.db").unwrap();
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran().last().unwrap(), "v0.2.0");
}

/// A version that kills the whole container never leaves a verdict: its starts are counted. The
/// database it touched meanwhile does not matter, the snapshot is still the last good state.
#[tokio::test]
async fn a_version_that_takes_the_container_down_is_given_up_after_three_starts() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    w.trying(3);
    w.set_mtime("engine.db", 7200);
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
    assert_eq!(w.pending().unwrap(), SNAP);
    let st = State::load(&w.layout());
    assert!(st.is_bad("0.2.0") && st.trying.is_none());
}

/// A power cut after the folder went away and before the state was written: the snapshot was staged
/// before that, and an engine may have run since. It is not staged a second time.
#[tokio::test]
async fn a_cut_after_the_rollback_does_not_put_the_snapshot_back_twice() {
    let w = world();
    fs::write(w.config().join("backups/pre-update-0.2.0.db"), SNAP).unwrap();
    w.trying(1);
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert!(w.pending().is_none());
    assert!(State::load(&w.layout()).trying.is_none());
}

/// The image changes under a version whose first start has no result yet.
#[tokio::test]
async fn another_image_in_the_middle_of_a_first_start() {
    let trying = |w: &World| {
        w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
        w.trying(1);
    };
    // Newer: it carries on with the database as it is.
    let w = world();
    trying(&w);
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.3.0")).await, 0);
    assert!(w.pending().is_none() && State::load(&w.layout()).trying.is_none());
    // Too old for the download: it gets the database from before the update.
    let w = world();
    trying(&w);
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.0.9")).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
    assert_eq!(w.pending().unwrap(), SNAP);
}

/// No room for a copy: the backup itself is moved into place.
#[tokio::test]
async fn the_snapshot_goes_back_even_when_it_can_not_be_copied() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 1"));
    // A folder in the way of the copy plays the full disk.
    fs::create_dir_all(w.config().join("restore-pending.db.partial/x")).unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.pending().unwrap(), SNAP);
}

/// The state file can not be written: no first start (its result could not be kept), no loop.
#[tokio::test]
async fn without_a_writable_state_file_the_update_waits() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    fs::create_dir_all(w.layout().state_file().join("x")).unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
}

/// The old engine asked for the restart and then hangs in its shutdown: it is stopped.
#[tokio::test]
async fn an_engine_that_hangs_after_asking_for_a_restart_is_stopped() {
    let w = world();
    let body = format!(
        "[ -e {f} ] && exit 0\ntouch {f}\necho x > \"{r}\"\nexec sleep 30",
        f = w.tmp.path().join("flag").display(),
        r = w.layout().restart_file().display()
    );
    fs::create_dir_all(&w.layout().root).unwrap();
    let started = std::time::Instant::now();
    assert_eq!(run(&w.opts(w.image_binary(&body), "0.1.0")).await, 0);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(w.ran(), vec!["image", "image"]);
}

/// `docker stop` during the first start says nothing about the version.
#[tokio::test]
async fn a_stop_during_the_first_start_is_passed_on_and_does_not_count() {
    let w = world();
    let body = "trap 'echo term >> \"$LOG\"; exit 0' TERM\necho armed >> \"$LOG\"\nwhile :; do sleep 0.1; done";
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", body));
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    let stop = async {
        while !w.ran().contains(&"armed".to_owned()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tx.send(rustix::process::Signal::TERM).await.unwrap();
        std::future::pending::<()>().await;
    };
    let code = tokio::select! { c = run_with(&o, rx) => c, () = stop => unreachable!() };
    assert_eq!(code, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "armed", "term"]);
    let st = State::load(&w.layout());
    assert!(st.bad.is_empty() && w.pending().is_none());
    assert_eq!(st.trying.unwrap().starts, 0);
}

/// One-off commands go to the version that runs and change nothing under a running server.
#[test]
fn tools_use_the_running_version_and_touch_nothing() {
    let w = world();
    let o = w.opts(w.image_binary(""), "0.1.0");
    assert_eq!(tool_binary(&o), o.image_binary);
    w.install("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    fs::create_dir_all(w.layout().partial_dir("0.3.0").unwrap()).unwrap();
    fs::write(w.layout().restart_file(), "x").unwrap();
    assert_eq!(
        tool_binary(&o),
        w.layout().version_dir("0.2.0").unwrap().join(store::BINARY)
    );
    assert!(w.layout().partial_dir("0.3.0").unwrap().exists());
    assert!(w.layout().restart_file().exists());
}

fn mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A disk that does not answer for a moment says nothing about a version that ran for weeks.
#[tokio::test]
async fn a_read_error_never_costs_a_good_version() {
    let w = world();
    w.install("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    let bin = w.layout().version_dir("0.2.0").unwrap().join(store::BINARY);
    mode(&bin, 0o000);
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    let heal = async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        mode(&bin, 0o755);
    };
    let (code, ()) = tokio::join!(run(&o), heal);
    assert_eq!(code, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
    // It stays unreadable: the second copy, made meanwhile, runs.
    mode(&bin, 0o000);
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"; 2]);
    // That one as well: the older image, which may not know the database any more, is not started,
    // people read why, and nothing is deleted.
    let spare = w.layout().version_dir("0.2.0").unwrap().join(store::SPARE);
    mode(&bin, 0o000);
    mode(&spare, 0o000);
    let mut o = o;
    o.read_again = Duration::from_millis(50);
    let (code, page) = told(&mut o).await;
    assert_eq!(code, Some(0));
    assert!(page.contains("0.2.0 can not be read"), "{page}");
    assert_eq!(w.ran().len(), 2);
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    // The whole folder does not answer.
    mode(&bin, 0o755);
    mode(&spare, 0o755);
    mode(&w.layout().root, 0o000);
    let (code, page) = told(&mut o).await;
    mode(&w.layout().root, 0o755);
    assert_eq!(code, Some(0));
    assert!(page.contains("updates can not be read"), "{page}");
    assert_eq!(w.ran().len(), 2);
}

/// A first start was stopped by `docker stop`, then the disk is full: the new version may have
/// changed the database, so the old one must not get it.
#[tokio::test]
async fn a_begun_first_start_goes_on_even_when_nothing_can_be_written() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    w.trying(0);
    fs::create_dir_all(w.layout().root.join(".state.json.tmp/x")).unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
}

/// The record of an old try never brings its old snapshot back into a new one.
#[tokio::test]
async fn a_new_try_uses_the_new_snapshot() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 1"));
    w.trying(1);
    // Downloaded again days later, with a new snapshot.
    fs::write(w.config().join("backups/second.db"), b"days later").unwrap();
    let dir = w.layout().version_dir("0.2.0").unwrap();
    fs::write(dir.join(store::SNAPSHOT), "second.db").unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.pending().unwrap(), b"days later");
}

/// Came up once, was removed, is downloaded again: a first start like any other.
#[tokio::test]
async fn a_version_downloaded_again_is_watched_again() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 1"));
    let mut st = State::default();
    st.mark_good("0.2.0");
    st.save(&w.layout()).unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "image"]);
    assert_eq!(w.pending().unwrap(), SNAP);
}

/// Its own number is not the one it was signed for: the server would offer the update for ever.
#[tokio::test]
async fn a_version_that_reports_another_number_goes_back() {
    let w = world();
    let body = "echo 0.1.5 > \"$SWIFTLY_READY_FILE\"\nexec sleep 30";
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", body));
    let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
    o.ready_timeout = Duration::from_secs(3);
    let code = tokio::time::timeout(Duration::from_secs(8), run(&o)).await;
    assert_eq!(code, Ok(0));
    assert_eq!(w.ran(), vec!["v0.2.0", "image"]);
    assert_eq!(State::load(&w.layout()).bad[0].reason, "wrong_version");
    assert_eq!(w.pending().unwrap(), SNAP);
}

/// The head of a SQLite file with this schema number.
fn db(schema: u8) -> Vec<u8> {
    let mut b = vec![0u8; 100];
    b[..15].copy_from_slice(b"SQLite format 3");
    b[63] = schema;
    b
}

/// An engine that says it is up with its schema number.
fn up(version: &str, schema: u8) -> String {
    format!("echo '{version} {schema}' > \"$SWIFTLY_READY_FILE\"")
}

/// What the real engine does with a staged restore, then it is up.
fn restoring(w: &World) -> String {
    format!(
        "cd '{}'; [ -e restore-pending.db ] && mv restore-pending.db engine.db; {}",
        w.config().display(),
        up("0.1.0", 5)
    )
}

/// 0.2.0 comes up with this schema (the database had 5) and dies half a second later.
fn dying(w: &World, schema: u8) {
    let body = format!("{}\nsleep 0.5\nexit 9", up("0.2.0", schema));
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", &body));
    fs::write(w.config().join("backups/pre-update-0.2.0.db"), db(5)).unwrap();
}

/// Runs the launcher until `done` holds (at most 20 s), then stops it like `docker stop`.
async fn run_until(o: &Opts, done: impl Fn() -> bool) -> (Option<i32>, bool) {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let stop = async {
        let mut ok = false;
        for _ in 0..200 {
            ok = done();
            if ok {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = tx.send(rustix::process::Signal::TERM).await;
        ok
    };
    let both = async { tokio::join!(run_with(o, rx), stop) };
    match tokio::time::timeout(Duration::from_secs(30), both).await {
        Ok((code, ok)) => (Some(code), ok),
        Err(_) => (None, false),
    }
}

/// It dies again and again after it said it is up, and never changed the database: the version
/// before takes over, and what people did stays.
#[tokio::test]
async fn early_crashes_end_an_update_that_did_not_change_the_schema() {
    let w = world();
    dying(&w, 5);
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    assert_eq!(run(&o).await, 9);
    assert_eq!(run(&o).await, 9);
    fs::write(w.config().join("engine.db"), b"watched since").unwrap();
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "v0.2.0", "v0.2.0", "image"]);
    assert!(State::load(&w.layout()).is_bad("0.2.0"));
    assert!(w.pending().is_none());
    assert_eq!(
        fs::read(w.config().join("engine.db")).unwrap(),
        b"watched since"
    );
}

/// The same with a changed schema: nothing is thrown away; the server stops and says what to do.
#[tokio::test]
async fn early_crashes_after_a_schema_change_stop_and_explain() {
    let w = world();
    dying(&w, 6);
    let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
    let port = free_port();
    o.port = Some(port);
    assert_eq!(run(&o).await, 9);
    assert_eq!(run(&o).await, 9);
    let page = move || {
        use std::io::{Read, Write};
        let mut all = String::new();
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n");
            let _ = s.read_to_string(&mut all);
        }
        all
    };
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let (seen2, stop) = (
        std::sync::Arc::clone(&seen),
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let stop2 = std::sync::Arc::clone(&stop);
    let asker = std::thread::spawn(move || {
        while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
            let p = page();
            if p.contains("go-back") {
                *seen2.lock().unwrap() = p;
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let (code, explained) = run_until(&o, || !seen.lock().unwrap().is_empty()).await;
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    asker.join().unwrap();
    assert!(explained, "no explanation");
    assert!(seen.lock().unwrap().starts_with("HTTP/1.1 503"));
    assert_eq!(code, Some(0));
    assert_eq!(w.ran(), vec!["v0.2.0", "v0.2.0", "v0.2.0"]);
    assert!(w.pending().is_none());
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    // The administrator decides: back to before the update.
    assert!(go_back(&o, None, false).is_err(), "only with a yes");
    assert!(w.pending().is_none() && !State::load(&w.layout()).is_bad("0.2.0"));
    go_back(&o, None, true).unwrap();
    let o = w.opts(w.image_binary(&restoring(&w)), "0.1.0");
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran().last().unwrap(), "image");
    assert_eq!(fs::read(w.config().join("engine.db")).unwrap(), db(5));
    // The version is not taken again.
    assert!(State::load(&w.layout()).is_bad("0.2.0"));
}

/// A version that ran long enough is settled: a crash loop later is the container's business.
#[tokio::test]
async fn a_settled_version_is_never_given_up() {
    let w = world();
    dying(&w, 5);
    let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
    o.settled_after = Duration::from_millis(50);
    for _ in 0..5 {
        assert_eq!(run(&o).await, 9);
    }
    assert_eq!(w.ran(), vec!["v0.2.0"; 5]);
}

/// It takes the whole container down after it came up: the launcher never sees the end.
#[tokio::test]
async fn starts_without_an_end_count_as_crashes() {
    let w = world();
    w.install("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    let st = State {
        last: Some(store::Last {
            version: "0.2.0".into(),
            snapshot: "pre-update-0.2.0.db".into(),
            changed: false,
            starts: 3,
            settled: false,
        }),
        ..State::default()
    };
    st.save(&w.layout()).unwrap();
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
}

/// The copy can not be put back right now: the older version does not start before it is.
#[tokio::test]
async fn a_rollback_that_fails_is_tried_again_before_any_older_version_starts() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 1"));
    let (dir, snap) = (
        w.config().join("backups"),
        w.config().join("backups/pre-update-0.2.0.db"),
    );
    mode(&snap, 0o000);
    mode(&dir, 0o500);
    let o = w.opts(w.image_binary(&restoring(&w)), "0.1.0");
    let heal = async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let before = w.ran();
        mode(&dir, 0o700);
        mode(&snap, 0o600);
        before
    };
    let (code, before) = tokio::join!(run(&o), heal);
    assert_eq!(before, vec!["v0.2.0"]);
    assert_eq!(code, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "image"]);
    assert_eq!(fs::read(w.config().join("engine.db")).unwrap(), SNAP);
    assert!(State::load(&w.layout()).back.is_none());
}

/// A power cut after the version was given up and before its copy was back.
#[tokio::test]
async fn a_rollback_cut_in_the_middle_goes_on() {
    let w = world();
    fs::write(w.config().join("engine.db"), b"changed by 0.2.0").unwrap();
    fs::write(w.config().join("backups/pre-update-0.2.0.db"), SNAP).unwrap();
    let st = State {
        back: Some(store::Back {
            version: "0.2.0".into(),
            snapshot: "pre-update-0.2.0.db".into(),
            staged: false,
            ..store::Back::default()
        }),
        ..State::default()
    };
    st.save(&w.layout()).unwrap();
    let o = w.opts(w.image_binary(&restoring(&w)), "0.1.0");
    assert_eq!(run(&o).await, 0);
    assert_eq!(fs::read(w.config().join("engine.db")).unwrap(), SNAP);
    // It is over: what people do from now on is never replaced again.
    fs::write(w.config().join("engine.db"), b"later").unwrap();
    assert_eq!(run(&o).await, 0);
    assert_eq!(fs::read(w.config().join("engine.db")).unwrap(), b"later");
}

/// The engine could not take the staged copy over: a fresh copy, and again.
#[tokio::test]
async fn a_staged_copy_the_engine_refuses_is_made_again() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 1"));
    let flag = w.tmp.path().join("flag");
    let body = format!(
        "if [ ! -e {f} ]; then touch {f}; echo rot > '{p}'; exit 1; fi\n{r}",
        f = flag.display(),
        p = w.config().join("restore-pending.db").display(),
        r = restoring(&w)
    );
    assert_eq!(run(&w.opts(w.image_binary(&body), "0.1.0")).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0", "image", "image"]);
    assert_eq!(fs::read(w.config().join("engine.db")).unwrap(), SNAP);
}

fn damage(file: &Path) {
    let mut b = fs::read(file).unwrap();
    let last = b.len() - 1;
    b[last] ^= 1;
    fs::write(file, b).unwrap();
}

/// One byte of a version in use rots: its second copy repairs it.
#[tokio::test]
async fn a_damaged_version_is_repaired_from_its_spare() {
    for file in [store::BINARY, store::MANIFEST, store::SIGNATURE] {
        let w = world();
        w.update("0.2.0", &w.sk, &w.script("v0.2.0", &up("0.2.0", 6)));
        let o = w.opts(w.image_binary("exit 0"), "0.1.0");
        assert_eq!(run(&o).await, 0);
        damage(&w.layout().version_dir("0.2.0").unwrap().join(file));
        assert_eq!(run(&o).await, 0);
        assert_eq!(w.ran(), vec!["v0.2.0", "v0.2.0"], "{file}");
    }
}

/// Both copies are gone: an older version that does not know the database is not started and
/// nothing is deleted. One that knows it takes over.
#[tokio::test]
async fn a_damaged_version_without_a_spare_never_gives_its_database_to_an_older_one() {
    for (image_schema, image_runs) in [(5, false), (6, true)] {
        let w = world();
        w.install("0.2.0", &w.sk, &w.script("v0.2.0", UP));
        let mut st = State::default();
        st.mark_good("0.2.0");
        st.schemas.insert("0.1.0".into(), image_schema);
        st.schemas.insert("0.2.0".into(), 6);
        st.save(&w.layout()).unwrap();
        damage(&w.layout().version_dir("0.2.0").unwrap().join(store::BINARY));
        let o = w.opts(w.image_binary("exit 0"), "0.1.0");
        let started = std::time::Instant::now();
        let (code, _) = run_until(&o, || started.elapsed() > Duration::from_millis(1500)).await;
        assert_eq!(code, Some(0));
        assert_eq!(!w.ran().is_empty(), image_runs);
        assert_eq!(w.layout().versions().is_empty(), image_runs);
    }
}

/// The engine says the cause passes (a full disk): back, but not banned.
#[tokio::test]
async fn a_passing_cause_does_not_ban_a_version() {
    let w = world();
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", "exit 75"));
    assert_eq!(run(&w.opts(w.image_binary("exit 0"), "0.1.0")).await, 0);
    let st = State::load(&w.layout());
    assert!(!st.is_bad("0.2.0"));
    assert_eq!(st.postponed.unwrap().version, "0.2.0");
    assert_eq!(w.pending().unwrap(), SNAP);
}

/// `docker run … admin …` between the download and the watched first start.
#[test]
fn tools_never_run_a_version_that_did_not_come_up() {
    let w = world();
    let o = w.opts(w.image_binary(""), "0.1.0");
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", UP));
    assert_eq!(tool_binary(&o), o.image_binary);
    w.trying(1);
    assert_eq!(tool_binary(&o), o.image_binary);
}

/// 0.2.0 ran for weeks (it came from `pre-update-0.2.0.db`), its database has schema 6.
fn weeks_on_0_2_0(w: &World) -> State {
    w.install("0.2.0", &w.sk, &w.script("v0.2.0", &up("0.2.0", 6)));
    fs::write(w.config().join("backups/pre-update-0.2.0.db"), db(5)).unwrap();
    fs::write(w.config().join("engine.db"), db(6)).unwrap();
    let mut st = State {
        last: Some(store::Last {
            version: "0.2.0".into(),
            snapshot: "pre-update-0.2.0.db".into(),
            changed: true,
            starts: 0,
            settled: true,
        }),
        ..State::default()
    };
    st.mark_good("0.2.0");
    st.schemas.insert("0.1.0".into(), 5);
    st.schemas.insert("0.2.0".into(), 6);
    st
}

/// 0.3.0 changed the database and hangs in its first start; the owner stops and goes back.
#[tokio::test]
async fn go_back_undoes_the_update_that_is_being_tried() {
    let w = world();
    let mut st = weeks_on_0_2_0(&w);
    w.update("0.3.0", &w.sk, &w.script("v0.3.0", "exec sleep 30"));
    fs::write(w.config().join("backups/pre-update-0.3.0.db"), db(6)).unwrap();
    fs::write(w.config().join("engine.db"), db(7)).unwrap();
    st.trying = Some(store::Trial {
        version: "0.3.0".into(),
        snapshot: "pre-update-0.3.0.db".into(),
        starts: 1,
    });
    st.save(&w.layout()).unwrap();
    let o = w.opts(w.image_binary(&up("0.1.0", 5)), "0.1.0");
    let says = go_back(&o, None, false).unwrap_err();
    assert!(says.contains("0.3.0"), "{says}");
    assert!(says.contains("pre-update-0.3.0.db"), "{says}");
    assert!(!says.contains("pre-update-0.2.0.db"), "{says}");
    go_back(&o, None, true).unwrap();
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
    assert_eq!(w.pending().unwrap(), db(6));
    let st = State::load(&w.layout());
    assert!(st.is_bad("0.3.0") && !st.is_bad("0.2.0"));
}

/// The way back from 0.3.0 has begun and the owner asks for it as well: the same way back.
#[tokio::test]
async fn go_back_during_a_way_back_keeps_the_good_version() {
    let w = world();
    let mut st = weeks_on_0_2_0(&w);
    fs::write(w.config().join("backups/pre-update-0.3.0.db"), db(6)).unwrap();
    fs::write(w.config().join("engine.db"), db(7)).unwrap();
    st.mark_bad("0.3.0", "crashed", 1);
    st.back = Some(store::Back {
        version: "0.3.0".into(),
        snapshot: "pre-update-0.3.0.db".into(),
        staged: false,
        ..store::Back::default()
    });
    st.save(&w.layout()).unwrap();
    let o = w.opts(w.image_binary(&up("0.1.0", 5)), "0.1.0");
    if let Err(says) = go_back(&o, None, false) {
        assert!(says.contains("0.3.0"), "{says}");
        assert!(!says.contains("pre-update-0.2.0.db"), "{says}");
    }
    let _ = go_back(&o, None, true);
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
    assert_eq!(w.pending().unwrap(), db(6));
}

/// A newer image took over since: the copy from before the old update is not "the last update".
#[test]
fn go_back_never_takes_the_copy_of_an_update_the_image_replaced() {
    let w = world();
    let st = weeks_on_0_2_0(&w);
    w.layout().discard("0.2.0");
    st.save(&w.layout()).unwrap();
    let o = w.opts(w.image_binary(""), "0.3.0");
    assert!(go_back(&o, None, true).is_err());
    assert_eq!(State::load(&w.layout()), st);
}

/// `--to`: the version that opens the copy stays; when none does, nothing is touched.
#[tokio::test]
async fn go_back_to_a_copy_keeps_the_version_that_opens_it() {
    let w = world();
    weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
    fs::write(w.config().join("backups/engine-1.db"), db(6)).unwrap();
    let o = w.opts(w.image_binary(&up("0.1.0", 5)), "0.1.0");
    go_back(&o, Some("engine-1.db"), true).unwrap();
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
    assert!(!State::load(&w.layout()).is_bad("0.2.0"));
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);

    let w = world();
    let st = weeks_on_0_2_0(&w);
    st.save(&w.layout()).unwrap();
    fs::write(w.config().join("backups/newer.db"), db(9)).unwrap();
    let o = w.opts(w.image_binary(""), "0.1.0");
    assert!(go_back(&o, Some("newer.db"), true).is_err());
    assert_eq!(State::load(&w.layout()), st);
    assert_eq!(w.layout().versions(), vec!["0.2.0".to_owned()]);
}

/// The dry run names every version that goes and the one that runs next.
#[test]
fn the_dry_run_of_go_back_to_names_what_goes() {
    let w = world();
    weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
    let o = w.opts(w.image_binary(""), "0.1.0");
    // The copy from before 0.2.0: 0.2.0 goes, the image runs.
    let says = go_back(&o, Some("pre-update-0.2.0.db"), false).unwrap_err();
    assert!(says.contains("0.2.0 is removed"), "{says}");
    assert!(says.contains("0.1.0 runs"), "{says}");
    go_back(&o, Some("pre-update-0.2.0.db"), true).unwrap();
    assert!(w.layout().versions().is_empty());
}

/// Two containers on one folder: the second one ends with a word and touches nothing.
#[tokio::test]
async fn a_second_start_on_the_same_folder_stops_itself() {
    let w = world();
    let mut st = weeks_on_0_2_0(&w);
    st.mark_bad("0.9.0", "crashed", 1);
    st.save(&w.layout()).unwrap();
    let first = fs::File::create(w.layout().lock_file()).unwrap();
    first.try_lock().unwrap();
    let mut o = w.opts(w.image_binary(""), "0.1.0");
    o.read_again = Duration::from_millis(50);
    let before = fs::read(w.layout().state_file()).unwrap();
    let code = tokio::time::timeout(Duration::from_secs(10), run(&o)).await;
    assert!(matches!(code, Ok(c) if c != 0), "{code:?}");
    assert!(w.ran().is_empty());
    assert_eq!(fs::read(w.layout().state_file()).unwrap(), before);
    // The other one ended: this one runs.
    drop(first);
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
}

/// A folder that can not be locked (some network shares) is no reason to lock everybody out.
#[tokio::test]
async fn a_folder_that_can_not_be_locked_still_runs() {
    let w = world();
    weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
    fs::create_dir_all(w.layout().lock_file()).unwrap();
    let o = w.opts(w.image_binary(""), "0.1.0");
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.2.0"]);
    go_back(&o, None, true).unwrap();
}

/// One byte of the way back rots, its second copy is fine: it is repaired and there when needed.
#[tokio::test]
async fn the_way_back_is_repaired_before_it_is_needed() {
    let w = world();
    weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
    store::make_spare(&w.layout(), "0.2.0").unwrap();
    damage(&w.layout().version_dir("0.2.0").unwrap().join(store::BINARY));
    w.update("0.3.0", &w.sk, &w.script("v0.3.0", "exit 1"));
    fs::write(w.config().join("backups/pre-update-0.3.0.db"), db(6)).unwrap();
    let o = w.opts(w.image_binary(&up("0.1.0", 5)), "0.1.0");
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["v0.3.0", "v0.2.0"]);
}

/// A backup is restored (the engine ends with 0 and Docker starts it again): that is no crash.
#[tokio::test]
async fn wanted_restarts_are_no_crashes() {
    let w = world();
    let body = format!("{}\nsleep 0.3\nexit 0", up("0.2.0", 5));
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", &body));
    fs::write(w.config().join("backups/pre-update-0.2.0.db"), db(5)).unwrap();
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    for _ in 0..5 {
        assert_eq!(run(&o).await, 0);
    }
    assert_eq!(w.ran(), vec!["v0.2.0"; 5]);
    assert!(!State::load(&w.layout()).is_bad("0.2.0"));
}

/// A port the launcher can take. Not one of the kernel (`:0`): between giving it back and the launcher's bind, any outgoing
/// connection of another test may get the same number, and the page never comes up. The kernel hands out 32768 and up by itself,
/// so this one is from below; the process id spreads tests that run side by side.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let start = std::process::id().wrapping_mul(7);
    loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(n < 12_000, "no free port");
        let port = 20_000 + u16::try_from(start.wrapping_add(n) % 12_000).unwrap();
        if std::net::TcpListener::bind(("0.0.0.0", port)).is_ok() {
            return port;
        }
    }
}

/// Runs the launcher until its page says something or an engine ran; `(exit code, the page)`.
async fn told(o: &mut Opts) -> (Option<i32>, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let port = free_port();
    o.port = Some(port);
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let ask = async {
        for _ in 0..80 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let Ok(mut s) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
                continue;
            };
            let mut all = String::new();
            let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n").await;
            let _ = tokio::time::timeout(Duration::from_secs(1), s.read_to_string(&mut all)).await;
            if !all.is_empty() {
                let _ = tx.send(rustix::process::Signal::TERM).await;
                return all;
            }
        }
        String::new()
    };
    let run = run_with(o, rx);
    tokio::pin!(run, ask);
    tokio::select! {
        code = &mut run => (Some(code), String::new()),
        page = &mut ask => (tokio::time::timeout(Duration::from_secs(5), run).await.ok(), page),
    }
}

/// The owner of the folder changed, or the disk gives errors: people read which folder it is and
/// what to do, and the server starts by itself once it is readable. Never an endless restart.
#[tokio::test]
async fn a_folder_that_can_not_be_read_is_explained_on_the_page() {
    for what in ["", "updates", "updates/state.json"] {
        let w = world();
        weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
        let path = if what.is_empty() {
            w.config()
        } else {
            w.config().join(what)
        };
        mode(&path, 0o000);
        let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
        o.read_again = Duration::from_millis(100);
        let (code, page) = told(&mut o).await;
        mode(&path, 0o755);
        assert_eq!(code, Some(0), "{what}: ended by itself");
        assert!(page.starts_with("HTTP/1.1 503"), "{what}: {page}");
        assert!(page.contains(&path.display().to_string()), "{what}: {page}");
        assert!(page.contains("PUID"), "{what}: {page}");
        assert!(w.ran().is_empty(), "{what}");
        // Readable again: nothing was lost.
        assert_eq!(run(&o).await, 0);
        assert_eq!(w.ran(), vec!["v0.2.0"], "{what}");
    }
}

/// The first copy gives a read error for good, the second one is whole: it runs.
#[tokio::test]
async fn a_version_that_can_not_be_read_runs_from_its_spare() {
    for file in [store::BINARY, store::MANIFEST, store::SIGNATURE] {
        let w = world();
        weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
        store::make_spare(&w.layout(), "0.2.0").unwrap();
        mode(&w.layout().version_dir("0.2.0").unwrap().join(file), 0o000);
        let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
        o.read_again = Duration::from_millis(50);
        assert_eq!(run(&o).await, 0, "{file}");
        assert_eq!(w.ran(), vec!["v0.2.0"], "{file}");
    }
}

/// 0.3.0 failed and the copy can not be put back because the disk is full: 0.2.0, minutes old,
/// ends with 75 before it touches anything. That is not its fault, however often it happens.
#[tokio::test]
async fn a_rollback_that_waits_for_room_is_never_the_fault_of_the_version_before() {
    for changed in [false, true] {
        let w = world();
        let mut st = weeks_on_0_2_0(&w);
        let full = w.tmp.path().join("full");
        fs::write(&full, b"").unwrap();
        let body = format!(
            "[ -e '{}' ] && exit 75; cd '{}'; [ -e restore-pending.db ] && mv restore-pending.db engine.db; {}",
            full.display(),
            w.config().display(),
            up("0.2.0", 6)
        );
        w.install("0.2.0", &w.sk, &w.script("v0.2.0", &body));
        st.last = Some(store::Last {
            version: "0.2.0".into(),
            snapshot: "pre-update-0.2.0.db".into(),
            changed,
            starts: 1,
            settled: false,
        });
        st.back = Some(store::Back {
            version: "0.3.0".into(),
            snapshot: "pre-update-0.3.0.db".into(),
            staged: false,
            ..store::Back::default()
        });
        st.save(&w.layout()).unwrap();
        fs::write(w.config().join("backups/pre-update-0.3.0.db"), db(6)).unwrap();
        fs::write(w.config().join("engine.db"), db(7)).unwrap();
        let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
        o.read_again = Duration::from_millis(50);
        // Several containers, each with several tries.
        for _ in 0..3 {
            let (code, page) = told(&mut o).await;
            assert_eq!(code, Some(0));
            assert!(!page.contains("abgestürzt"), "{page}");
        }
        fs::remove_file(&full).unwrap();
        assert_eq!(run(&o).await, 0);
        let mut ran = w.ran();
        ran.dedup();
        assert_eq!(ran, vec!["v0.2.0"], "changed: {changed}");
        assert!(!State::load(&w.layout()).is_bad("0.2.0"));
        assert_eq!(fs::read(w.config().join("engine.db")).unwrap(), db(6));
    }
}

/// A record without the name of a copy never moves the folder with all copies.
#[tokio::test]
async fn a_rollback_without_a_copy_leaves_the_backups_alone() {
    let w = world();
    let st = State {
        back: Some(store::Back {
            version: "0.2.0".into(),
            snapshot: String::new(),
            staged: false,
            ..store::Back::default()
        }),
        ..State::default()
    };
    st.save(&w.layout()).unwrap();
    fs::write(w.config().join("engine.db"), db(5)).unwrap();
    fs::write(w.config().join("backups/engine-1.db"), db(5)).unwrap();
    let mut o = w.opts(w.image_binary("exit 0"), "0.1.0");
    o.read_again = Duration::from_millis(50);
    let (_, page) = told(&mut o).await;
    assert!(w.config().join("backups/engine-1.db").is_file());
    assert!(!w.config().join("restore-pending.db").exists());
    assert!(page.contains("go-back --to"), "{page}");
}

/// Somebody goes back on purpose and later installs the same version again by hand: it is tried
/// like any new one. Without the mark of the button it stays away.
#[tokio::test]
async fn a_version_left_on_purpose_comes_back_only_by_hand() {
    let w = world();
    let mut st = State::default();
    st.mark_bad("0.2.0", store::GONE_BACK, 7);
    st.save(&w.layout()).unwrap();
    let o = w.opts(w.image_binary("exit 0"), "0.1.0");
    w.update("0.2.0", &w.sk, &w.script("v0.2.0", &up("0.2.0", 5)));
    assert_eq!(run(&o).await, 0);
    assert_eq!(w.ran(), vec!["image"]);
    assert!(w.layout().versions().is_empty());

    for (at, runs) in [("6", false), ("7", true)] {
        w.update("0.2.0", &w.sk, &w.script("v0.2.0", &up("0.2.0", 5)));
        let dir = w.layout().version_dir("0.2.0").unwrap();
        fs::write(dir.join(store::AGAIN), at).unwrap();
        assert_eq!(run(&o).await, 0);
        assert_eq!(w.ran().last().unwrap() == "v0.2.0", runs, "{at}");
    }
    assert!(!State::load(&w.layout()).is_bad("0.2.0"));
    // Going back once more counts again, whatever is left of the folder.
    go_back(&o, None, true).unwrap();
    assert!(State::load(&w.layout()).left_at("0.2.0").is_some());
}

/// Many ways back: the dry run names the replaced database that goes for good.
#[test]
fn the_dry_run_of_go_back_names_the_database_that_is_deleted() {
    let w = world();
    weeks_on_0_2_0(&w).save(&w.layout()).unwrap();
    fs::write(w.config().join("backups/engine-1.db"), db(6)).unwrap();
    let o = w.opts(w.image_binary(""), "0.1.0");
    let says = || go_back(&o, Some("engine-1.db"), false).unwrap_err();
    // The one from long ago, and two that were used for an hour each.
    let hour = 3600;
    for (file, ago) in [
        ("engine.db", 0),
        ("engine.db.before-restore.20260101-000000", 9 * hour),
        ("engine.db.before-restore.20260102-000000", 5 * hour),
        ("engine.db.before-restore", 4 * hour),
    ] {
        let p = w.config().join(file);
        assert!(!says().contains("deleted"));
        fs::write(&p, db(6)).unwrap();
        let t = std::time::SystemTime::now() - Duration::from_secs(ago);
        let f = fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(t).unwrap();
    }
    let says = says();
    assert!(says.contains("before-restore is deleted"), "{says}");
    assert!(says.contains("stays as /config/engine.db.before-restore"));
}
