//! Self-update inside the one container: the daily look at the GitHub
//! releases, the state the admin page shows, and (later steps) the download and the restart.
//!
//! The look sends nothing but the request itself: no server id, no version, no user data, no
//! cookie. It is off when the admin or `SWIFTLY_UPDATE_CHECK=false` says so, and in a build
//! that was not told whose releases to follow ([`REPO_OWNER`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use engine_api_swiftly::{Fut, UpdateError, UpdateHost, UpdateProgress, UpdateView};
use engine_db::Store;
use engine_domain::SettingRepo;
use engine_update::manifest::{Manifest, ManifestError, platform};
use engine_update::releases::{self, Release};
use engine_update::store::{self, Layout, State, Unusable};
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::config::Config;
use crate::dbsafe;
use crate::gate::{Offset, Window};

/// The GitHub account whose releases this build follows: `SWIFTLY_REPO_OWNER` at build time, which
/// the release workflow sets to the owner of the repository. Without it (a build from source, the
/// tests) the check is off.
pub const REPO_OWNER: Option<&str> = option_env!("SWIFTLY_REPO_OWNER");
const REPO_NAME: &str = "swiftly-engine";

const KEY_CHECK: &str = "update.check";
const KEY_AUTO: &str = "update.auto";
const KEY_STATE: &str = "update.state";
/// The update waits for the last person to finish, then it goes on by itself.
const KEY_WHEN_FREE: &str = "update.when_free";

/// The answer of the releases API is a list of at most 20 releases with their texts and files.
const BODY_MAX: usize = 4 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// A manual check within this time returns the last result instead of asking GitHub again.
const MANUAL_GAP_MS: i64 = 60_000;
/// A download may be slow but not silent.
const DOWNLOAD_IDLE: Duration = Duration::from_secs(60);
const DOWNLOAD_MAX: Duration = Duration::from_secs(6 * 3600);
/// The automatic update does not try the same version again before this: the next night at the
/// earliest.
const AUTO_AGAIN_MS: i64 = 20 * 3600 * 1000;

/// What the last look found. Stored under `update.state`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    pub latest: Option<Release>,
    pub etag: Option<String>,
    /// Unix ms of the last look, 0 when there was none.
    pub checked_at: i64,
    /// The last look worked.
    pub ok: bool,
    /// The newest version the administrators were told about.
    pub notified: Option<String>,
    /// Why the newest release was refused: `bad_signature`, `bad_hash`, `no_file`,
    /// `needs_image`, `download_failed`, `backup_failed`, `no_space`, `can_not_run`. The next daily look clears it, but not a
    /// wrong signature (only another version does) and not `needs_image` (the image does).
    #[serde(default)]
    pub problem: Option<String>,
    /// For `needs_image`: the image version the release asks for.
    #[serde(default)]
    pub needs_image: Option<String>,
    /// The version the server last restarted for.
    #[serde(default)]
    pub tried: Option<Tried>,
    /// The look was made by a server that takes prereleases. The list is only filtered when it is
    /// read, so what is stored counts for this channel only.
    #[serde(default)]
    pub betas: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tried {
    pub version: String,
    /// Unix ms.
    pub at: i64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(unix)]
fn same_disk(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p| std::fs::metadata(p).map(|m| m.dev()).ok();
    dev(a) == dev(b)
}

#[cfg(not(unix))]
fn same_disk(_: &std::path::Path, _: &std::path::Path) -> bool {
    true
}

/// The one running update; its end frees the place, unless the restart follows.
struct Claim {
    progress: Arc<Mutex<Option<UpdateProgress>>>,
    keep: bool,
}

impl Claim {
    fn phase(&self, phase: &'static str) {
        self.set(phase, 0, 0);
    }

    fn set(&self, phase: &'static str, done: u64, total: u64) {
        *lock(&self.progress) = Some(UpdateProgress { phase, done, total });
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.keep {
            *lock(&self.progress) = None;
        }
    }
}

/// Tells the administrators about a new version (the bell). Blocking work stays inside.
pub type Announce = Arc<dyn Fn(String) + Send + Sync>;

pub struct Updates {
    store: Store,
    cfg: Config,
    clock: Arc<dyn Clock>,
    http: reqwest::Client,
    announce: Announce,
    /// One look or update at a time.
    busy: tokio::sync::Mutex<()>,
    version: String,
    /// The version of the image's own binary (what a release's `min_image` is compared with); the
    /// launcher passes it in `SWIFTLY_IMAGE_VERSION`.
    image: String,
    layout: Layout,
    /// The release key; `None` before the first release. Tests set their own.
    key: Option<[u8; 32]>,
    /// Ends the process so the launcher starts the new version.
    restart: Arc<dyn Fn() + Send + Sync>,
    /// The engine was started by the launcher (`SWIFTLY_LAUNCHER=1`); only then a download can run.
    launcher: bool,
    playing: Arc<dyn Fn() -> bool + Send + Sync>,
    playing_now: Arc<dyn Fn() -> bool + Send + Sync>,
    scanning: Arc<dyn Fn() -> bool + Send + Sync>,
    offset: Offset,
    window: Arc<dyn Fn() -> Window + Send + Sync>,
    probe: Probe,
    /// The update that runs now.
    progress: Arc<Mutex<Option<UpdateProgress>>>,
    /// The version folder and the snapshot of an update that waits for the restart.
    armed: Mutex<Option<(PathBuf, String)>>,
    /// The last problem as in [`Saved`]: with a full disk the database does not take it.
    trouble: Mutex<Option<(String, Option<String>)>>,
}

/// A release must be public this long before the automatic update takes it, so that a release
/// that is pulled again quickly never reaches everybody.
pub const AUTO_MIN_AGE_SECS: i64 = 3 * 24 * 3600;

/// A window only for updates from `SWIFTLY_UPDATE_WINDOW` (`HH:MM-HH:MM`). Without one, or with a
/// wrong value, updates keep to the quiet hours of the settings.
#[must_use]
pub fn window_from_env() -> Option<Window> {
    let v = std::env::var("SWIFTLY_UPDATE_WINDOW").ok()?;
    let w = Window::parse(&v);
    if w.is_none() {
        tracing::warn!(value = %v, "SWIFTLY_UPDATE_WINDOW is not HH:MM-HH:MM, using the quiet hours of the settings");
    }
    w
}

/// Does this downloaded program run on this computer, and is it this version?
pub type Probe = Arc<dyn Fn(&std::path::Path, &str) -> bool + Send + Sync>;

/// How long a program may take to say its version: a slow disk reads it for the first time.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Asks the verified program for its version, before anybody is interrupted for it. A settings
/// folder from which nothing may be started, or a system that is too old for the program, shows here
/// and not after the restart.
#[must_use]
pub fn says_version(binary: &std::path::Path, version: &str) -> bool {
    let child = std::process::Command::new(binary)
        .arg("version")
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("the downloaded version can not be started here: {e}");
            return false;
        }
    };
    let started = std::time::Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if started.elapsed() < PROBE_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let mut said = String::new();
    if let Some(out) = child.stdout.take() {
        use std::io::Read;
        let _ = out.take(256).read_to_string(&mut said);
    }
    let same = engine_update::version::parse(said.trim())
        .is_some_and(|v| Some(v) == engine_update::version::parse(version));
    if !ended || !same {
        tracing::error!("the downloaded version does not say that it is {version}");
    }
    ended && same
}

/// The settings of the service that are not the store, the clock or the config.
pub struct Wiring {
    /// Somebody plays (or just did).
    pub playing: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Somebody plays at this moment.
    pub playing_now: Arc<dyn Fn() -> bool + Send + Sync>,
    /// A scan or a backup runs.
    pub scanning: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Local time zone offset in seconds for a Unix time.
    pub offset: Offset,
    /// When automatic updates may run: the quiet hours of the settings, or `SWIFTLY_UPDATE_WINDOW`.
    pub window: Arc<dyn Fn() -> Window + Send + Sync>,
    pub probe: Probe,
    pub announce: Announce,
    pub restart: Arc<dyn Fn() + Send + Sync>,
    pub key: Option<[u8; 32]>,
    pub image: String,
    pub launcher: bool,
}

/// Who asked for the update, and so what it waits for before the restart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// The button, with nobody playing: whoever begins meanwhile is not cut off.
    Now,
    /// The button while somebody played: two quiet minutes.
    WhenFree,
    /// The switch: everything [`Updates::auto_wait`] looks at.
    Night,
}

/// Somebody else filled the disk during the download: that is said as what it is.
fn not_written(e: &std::io::Error) -> &'static str {
    if matches!(
        e.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    ) {
        "no_space"
    } else {
        "download_failed"
    }
}

/// May a redirect go there? GitHub's own hosts over https, or the same host as the first request
/// (the lab server and the tests).
fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let to = attempt.url().clone();
        let same_host = attempt.previous().first().is_some_and(|first| {
            first.host_str() == to.host_str() && first.scheme() == to.scheme()
        });
        let github = to.scheme() == "https"
            && to.host_str().is_some_and(|h| {
                h == "github.com"
                    || h == "api.github.com"
                    || h.ends_with(".github.com")
                    || h.ends_with(".githubusercontent.com")
            });
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if same_host || github {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

impl Updates {
    #[must_use]
    pub fn new(
        store: Store,
        cfg: Config,
        clock: Arc<dyn Clock>,
        wiring: Wiring,
        version: &str,
    ) -> Arc<Self> {
        let cfg_dir = cfg.config_dir.clone();
        let http = reqwest::Client::builder()
            .user_agent("Swiftly-Engine")
            .redirect(redirect_policy())
            .build()
            .unwrap_or_default();
        let me = Updates {
            store,
            cfg,
            clock,
            http,
            announce: wiring.announce,
            busy: tokio::sync::Mutex::new(()),
            version: version.to_owned(),
            image: wiring.image,
            layout: Layout::new(&cfg_dir),
            key: wiring.key,
            restart: wiring.restart,
            launcher: wiring.launcher,
            playing: wiring.playing,
            playing_now: wiring.playing_now,
            scanning: wiring.scanning,
            offset: wiring.offset,
            window: wiring.window,
            probe: wiring.probe,
            progress: Arc::default(),
            armed: Mutex::default(),
            trouble: Mutex::default(),
        };
        me.absorb_problem();
        Arc::new(me)
    }

    /// The releases list address, or `None` when this build follows none.
    fn source(&self) -> Option<String> {
        if let Some(s) = self.cfg.update_source.as_ref().filter(|s| !s.is_empty()) {
            return Some(s.clone());
        }
        REPO_OWNER.filter(|o| !o.is_empty()).map(|owner| {
            format!("https://api.github.com/repos/{owner}/{REPO_NAME}/releases?per_page=20")
        })
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        SettingRepo::get(&self.store, key)
            .ok()
            .flatten()
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    /// False when the database did not take it (a full disk).
    fn set_flag(&self, key: &str, on: bool) -> bool {
        SettingRepo::set(
            &self.store,
            key,
            serde_json::Value::Bool(on),
            self.clock.now_ms(),
        )
        .is_ok()
    }

    /// An update waits for the last person to finish.
    fn when_free(&self) -> bool {
        self.flag(KEY_WHEN_FREE, false)
    }

    /// This server can install updates itself.
    fn supported(&self) -> bool {
        self.launcher && self.key.is_some() && self.source().is_some()
    }

    /// The daily look is on: neither the variable nor the admin switched it off.
    #[must_use]
    pub fn check_enabled(&self) -> bool {
        self.cfg.update_check && self.flag(KEY_CHECK, true)
    }

    #[must_use]
    pub fn auto_enabled(&self) -> bool {
        self.flag(KEY_AUTO, false)
    }

    #[must_use]
    pub fn saved(&self) -> Saved {
        let mut s: Saved = SettingRepo::get(&self.store, KEY_STATE)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        // Another image, another channel: nothing is known about it yet.
        let betas = releases::follows_betas(&self.version);
        let foreign = s
            .latest
            .as_ref()
            .is_some_and(|r| !betas && releases::follows_betas(&r.version));
        if foreign || s.betas.is_some_and(|b| b != betas) {
            s = Saved {
                notified: s.notified,
                tried: s.tried,
                ..Saved::default()
            };
        }
        if s.problem.is_none()
            && let Some((code, image)) = lock(&self.trouble).clone()
        {
            s.problem = Some(code);
            s.needs_image = image;
        }
        // The fitting image came.
        if s.problem.as_deref() == Some("needs_image")
            && s.needs_image
                .as_deref()
                .is_none_or(|i| engine_update::version::at_least(&self.image, i))
        {
            s.problem = None;
            s.needs_image = None;
        }
        s
    }

    fn save(&self, s: &Saved) {
        let s = Saved {
            betas: Some(releases::follows_betas(&self.version)),
            ..s.clone()
        };
        if let Ok(v) = serde_json::to_value(&s) {
            let _ = SettingRepo::set(&self.store, KEY_STATE, v, self.clock.now_ms());
        }
    }

    /// What the admin page shows.
    #[must_use]
    pub fn current_view(&self) -> UpdateView {
        let saved = self.saved();
        let check = self.check_enabled();
        let off = if !check {
            Some("disabled")
        } else if self.source().is_none() {
            Some("no_source")
        } else {
            None
        };
        let latest = saved.latest.as_ref().map(|r| r.version.clone());
        let newer = latest
            .as_deref()
            .is_some_and(|l| engine_update::version::newer(l, &self.version));
        let launcher_state = State::load(&self.layout);
        // Somebody went back from it on purpose: that is no failure, and the button takes it again.
        let left = latest
            .as_deref()
            .is_some_and(|l| newer && launcher_state.left_at(l).is_some());
        let failed_version = latest
            .clone()
            .filter(|l| launcher_state.is_bad(l) && newer && !left);
        let downloaded = latest.clone().filter(|l| {
            newer
                && !launcher_state.is_bad(l)
                && self
                    .layout
                    .version_dir(l)
                    .is_some_and(|d| d.join(store::BINARY).is_file())
        });
        let problem = saved.problem.as_deref().filter(|_| newer);
        let (state, reason) = if let Some(why) = off {
            ("off", Some(why))
        } else if failed_version.is_some() {
            ("failed", Some("start_failed"))
        } else if let Some(p) = problem {
            match p {
                "no_space" => ("failed", Some("no_space")),
                "needs_image" => ("needs_image", None),
                "bad_signature" => ("failed", Some("bad_signature")),
                "bad_hash" => ("failed", Some("bad_hash")),
                "no_file" => ("failed", Some("no_file")),
                "backup_failed" => ("failed", Some("backup_failed")),
                "can_not_run" => ("failed", Some("can_not_run")),
                _ => ("failed", Some("download_failed")),
            }
        } else if newer
            && launcher_state
                .postponed
                .as_ref()
                .is_some_and(|p| Some(&p.version) == latest.as_ref())
        {
            ("failed", Some("start_postponed"))
        } else if saved.latest.is_none() {
            (
                "unknown",
                (!saved.ok && saved.checked_at > 0).then_some("check_failed"),
            )
        } else if newer {
            ("outdated", left.then_some(store::GONE_BACK))
        } else if !saved.ok {
            // It was the newest one at the last look that worked; nobody knows about now.
            ("unknown", Some("check_failed"))
        } else {
            ("current", None)
        };
        let when_free = newer && self.when_free();
        let signed = saved.latest.as_ref().is_some_and(Release::is_signed);
        UpdateView {
            supported: self.supported(),
            installable: newer
                && self.supported()
                && signed
                && state != "needs_image"
                && !(state == "failed" && matches!(reason, Some("start_failed" | "bad_signature"))),
            when_free,
            playing: if when_free {
                (self.playing)()
            } else {
                (self.playing_now)()
            },
            notes: saved
                .latest
                .as_ref()
                .filter(|_| newer)
                .map(|r| r.notes.clone())
                .unwrap_or_default(),
            window: (self.window)().text(),
            current: self.version.clone(),
            latest,
            state,
            reason,
            checked_at: (saved.checked_at > 0).then_some(saved.checked_at),
            release_url: saved
                .latest
                .as_ref()
                .map(|r| r.page.clone())
                .filter(|p| !p.is_empty()),
            check: self.cfg.update_check && self.flag(KEY_CHECK, true),
            auto: self.auto_enabled(),
            downloaded,
            failed_version,
            needs_image: saved.needs_image.clone(),
            auto_wait: (self.auto_enabled() && newer && state != "off")
                .then(|| self.auto_wait())
                .flatten(),
            progress: lock(&self.progress).clone(),
        }
    }

    /// Asks the releases API once and stores the result. `manual` calls within a minute of the
    /// last look return the last result.
    pub async fn check(&self, manual: bool) -> UpdateView {
        if manual && lock(&self.progress).is_some() {
            return self.current_view();
        }
        let _one = self.busy.lock().await;
        let Some(source) = self.source() else {
            return self.current_view();
        };
        if !self.check_enabled() {
            return self.current_view();
        }
        let mut saved = self.saved();
        let now = self.clock.now_ms();
        if manual && saved.checked_at > 0 && now - saved.checked_at < MANUAL_GAP_MS {
            return self.current_view();
        }
        // The cause may be gone: the next night may try again.
        if !matches!(
            saved.problem.as_deref(),
            Some("bad_signature" | "needs_image")
        ) {
            saved.problem = None;
            *lock(&self.trouble) = None;
        }
        match self.fetch(&source, saved.etag.as_deref()).await {
            Ok(Fetched::Same) => {
                saved.checked_at = now;
                saved.ok = true;
            }
            Ok(Fetched::List { body, etag }) => {
                saved.checked_at = now;
                match releases::newest(&body, &self.version) {
                    Some(r) => {
                        if saved.latest.as_ref().map(|l| &l.version) != Some(&r.version) {
                            saved.problem = None;
                            saved.needs_image = None;
                            *lock(&self.trouble) = None;
                        }
                        saved.latest = Some(r);
                        saved.etag = etag;
                        saved.ok = true;
                    }
                    None => {
                        saved.ok = false;
                        tracing::warn!("update check: the answer holds no release");
                    }
                }
            }
            Err(why) => {
                saved.checked_at = now;
                saved.ok = false;
                tracing::warn!(reason = why, "update check failed, trying again tomorrow");
            }
        }
        // One bell notice per new version.
        if let Some(r) = &saved.latest {
            let newer = engine_update::version::newer(&r.version, &self.version);
            if newer && saved.notified.as_deref() != Some(r.version.as_str()) {
                saved.notified = Some(r.version.clone());
                (self.announce)(r.version.clone());
            }
        }
        self.save(&saved);
        self.current_view()
    }

    async fn fetch(&self, url: &str, etag: Option<&str>) -> Result<Fetched, &'static str> {
        let mut req = self
            .http
            .get(url)
            .timeout(CHECK_TIMEOUT)
            .header("Accept", "application/vnd.github+json");
        if let Some(e) = etag {
            req = req.header("If-None-Match", e);
        }
        let mut resp = req.send().await.map_err(|_| "no_answer")?;
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(Fetched::Same);
        }
        if !resp.status().is_success() {
            return Err("http_status");
        }
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if resp.content_length().is_some_and(|n| n > BODY_MAX as u64) {
            return Err("too_big");
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| "no_answer")? {
            body.extend_from_slice(&chunk);
            if body.len() > BODY_MAX {
                return Err("too_big");
            }
        }
        Ok(Fetched::List { body, etag })
    }

    /// May the engine fetch this address? GitHub's hosts over https; with a lab source set, that
    /// source's own host as well.
    fn download_allowed(&self, url: &str) -> bool {
        let Ok(u) = reqwest::Url::parse(url) else {
            return false;
        };
        if let Some(src) = self.cfg.update_source.as_deref().filter(|s| !s.is_empty())
            && reqwest::Url::parse(src).is_ok_and(|s| s.host_str() == u.host_str())
        {
            return true;
        }
        u.scheme() == "https"
            && u.host_str().is_some_and(|h| {
                h == "github.com"
                    || h.ends_with(".github.com")
                    || h.ends_with(".githubusercontent.com")
            })
    }

    /// Downloads `url` into `dest`, at most `max` bytes. With a claim, its progress shows.
    async fn download(
        &self,
        url: &str,
        max: u64,
        dest: &std::path::Path,
        claim: Option<&Claim>,
    ) -> Result<(), &'static str> {
        use tokio::io::AsyncWriteExt;
        if !self.download_allowed(url) {
            return Err("download_failed");
        }
        let send = self.http.get(url).timeout(DOWNLOAD_MAX).send();
        let mut resp = tokio::time::timeout(DOWNLOAD_IDLE, send)
            .await
            .map_err(|_| "download_failed")?
            .map_err(|_| "download_failed")?;
        if !resp.status().is_success() || resp.content_length().is_some_and(|n| n > max) {
            return Err("download_failed");
        }
        let mut f = tokio::fs::File::create(dest)
            .await
            .map_err(|e| not_written(&e))?;
        let mut total = 0u64;
        while let Some(chunk) = tokio::time::timeout(DOWNLOAD_IDLE, resp.chunk())
            .await
            .map_err(|_| "download_failed")?
            .map_err(|_| "download_failed")?
        {
            total += chunk.len() as u64;
            if total > max {
                return Err("download_failed");
            }
            f.write_all(&chunk).await.map_err(|e| not_written(&e))?;
            if let Some(c) = claim {
                c.set("downloading", total, max);
            }
        }
        f.sync_all().await.map_err(|e| not_written(&e))?;
        Ok(())
    }

    /// Is there room for the program (twice: the second copy repairs the first), the copies of the
    /// database (the snapshot, the last copy next to it, the one the new version makes before it
    /// changes the database, the one a rollback puts back) and what a start needs? An update that
    /// fills the disk would end the next start.
    fn has_room(&self, program: u64) -> bool {
        let Ok(db) = std::fs::metadata(self.cfg.db_path()).map(|m| m.len()) else {
            return true;
        };
        let reserve = self.cfg.min_free_mb.saturating_mul(1024 * 1024) / 5;
        let backups = self.cfg.backup_dir();
        let (settings, copies) = (
            program
                .saturating_mul(2)
                .saturating_add(db)
                .saturating_add(reserve),
            db.saturating_mul(3),
        );
        let free = crate::checks::free_bytes;
        let (Some(a), Some(b)) = (free(&self.cfg.config_dir), free(&backups)) else {
            // Not known (or no folder yet): the copy itself will tell.
            return true;
        };
        if same_disk(&self.cfg.config_dir, &backups) {
            a >= settings.saturating_add(copies)
        } else {
            a >= settings && b >= copies
        }
    }

    fn refuse(&self, code: &'static str, min_image: Option<String>) -> UpdateError {
        // Whoever waited for it reads why, and decides again.
        self.set_flag(KEY_WHEN_FREE, false);
        let mut saved = self.saved();
        saved.problem = Some(code.to_owned());
        saved.needs_image.clone_from(&min_image);
        *lock(&self.trouble) = Some((code.to_owned(), min_image));
        self.save(&saved);
        UpdateError::Refused(
            match code {
                "needs_image" => {
                    "Diese Version braucht ein neueres Image. Hole zuerst das neue Image."
                }
                "bad_signature" => {
                    "Die Signatur dieser Version stimmt nicht. Sie wird nicht installiert."
                }
                "bad_hash" => {
                    "Die heruntergeladene Datei ist beschädigt. Versuche es später noch einmal."
                }
                "no_space" => {
                    "Für das Update ist zu wenig Speicherplatz frei. Schaffe Platz im Ordner /config."
                }
                "backup_failed" => {
                    "Die Sicherung vor dem Update hat nicht geklappt. Prüfe den freien Speicherplatz."
                }
                "can_not_run" => {
                    "Diese Version läuft auf diesem Rechner nicht. Hole das neue Image."
                }
                "no_file" => "Zu dieser Version gibt es keine Datei für diesen Rechner.",
                _ => "Das Herunterladen hat nicht geklappt. Versuche es später noch einmal.",
            }
            .to_owned(),
        )
    }

    /// Fetches the newest release into `updates/<version>/` and verifies it (the signature, the
    /// version, the image, the checksum). Nothing appears under its real name before everything
    /// holds. Returns the version.
    async fn fetch_release(&self, saved: &Saved, claim: &Claim) -> Result<String, UpdateError> {
        let Some(key) = self.key else {
            return Err(UpdateError::Refused(
                "Diese Version kann sich noch nicht selbst aktualisieren. Hole das neue Image."
                    .into(),
            ));
        };
        let rel = saved.latest.clone().ok_or_else(|| {
            UpdateError::Refused(
                "Es ist noch keine Version bekannt. Prüfe zuerst auf Updates.".into(),
            )
        })?;
        if !engine_update::version::newer(&rel.version, &self.version) {
            return Err(UpdateError::Refused(
                "Du hast schon die neueste Version.".into(),
            ));
        }
        let partial = self
            .layout
            .partial_dir(&rel.version)
            .ok_or_else(|| self.refuse("download_failed", None))?;
        let _ = tokio::fs::remove_dir_all(&partial).await;
        claim.phase("downloading");
        tokio::fs::create_dir_all(&partial).await.map_err(|e| {
            tracing::error!("the folder for the update can not be made: {e}");
            self.refuse(not_written(&e), None)
        })?;
        let file_url = |name: &str| {
            rel.files
                .iter()
                .find(|f| f.name == name)
                .map(|f| f.url.clone())
        };
        let (Some(m_url), Some(s_url)) = (file_url(store::MANIFEST), file_url(store::SIGNATURE))
        else {
            return Err(self.refuse("no_file", None));
        };
        for (url, name, max) in [
            (m_url, store::MANIFEST, 64 * 1024),
            (s_url, store::SIGNATURE, 1024),
        ] {
            if let Err(code) = self.download(&url, max, &partial.join(name), None).await {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                return Err(self.refuse(code, None));
            }
        }
        // The manifest first: it names the file, its size and the image it needs.
        let manifest_bytes = tokio::fs::read(partial.join(store::MANIFEST))
            .await
            .unwrap_or_default();
        let sig = tokio::fs::read_to_string(partial.join(store::SIGNATURE))
            .await
            .unwrap_or_default();
        let manifest: Manifest = match Manifest::open(&manifest_bytes, &sig, &key) {
            Ok(m) => m,
            // A release of another program is not signed for this one.
            Err(ManifestError::BadSignature | ManifestError::OtherProduct(_)) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                return Err(self.refuse("bad_signature", None));
            }
            Err(_) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                return Err(self.refuse("download_failed", None));
            }
        };
        if engine_update::version::parse(&manifest.version)
            != engine_update::version::parse(&rel.version)
        {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(self.refuse("bad_signature", None));
        }
        if manifest.check_image(&self.image).is_err() {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(self.refuse("needs_image", Some(manifest.min_image.clone())));
        }
        let Ok(asset) = manifest.asset(platform()) else {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(self.refuse("no_file", None));
        };
        let Some(url) = file_url(&asset.name) else {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(self.refuse("no_file", None));
        };
        if !self.has_room(asset.size) {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(self.refuse("no_space", None));
        }
        if let Err(code) = self
            .download(&url, asset.size, &partial.join(store::BINARY), Some(claim))
            .await
        {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(self.refuse(code, None));
        }
        claim.phase("checking");
        let (layout, version, image) =
            (self.layout.clone(), rel.version.clone(), self.image.clone());
        let committed = tokio::task::spawn_blocking(move || {
            store::commit(&layout, &version, &key, &image, platform())
        })
        .await
        .map_err(|_| self.refuse("download_failed", None))?;
        match committed {
            Ok(_) => Ok(rel.version),
            Err(Unusable::Manifest(ManifestError::BadHash)) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                Err(self.refuse("bad_hash", None))
            }
            Err(Unusable::Manifest(ManifestError::BadSignature)) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                Err(self.refuse("bad_signature", None))
            }
            Err(_) => {
                let _ = tokio::fs::remove_dir_all(&partial).await;
                Err(self.refuse("download_failed", None))
            }
        }
    }

    /// What stops an update before it begins.
    fn refusal(&self) -> Option<UpdateError> {
        let saved = self.saved();
        let state = State::load(&self.layout);
        let failed = |v: &str| state.is_bad(v) && state.left_at(v).is_none();
        let why = if !self.launcher {
            "Dieser Start kann sich nicht selbst aktualisieren. Hole das neue Image."
        } else if self.key.is_none() {
            "Diese Version kann sich noch nicht selbst aktualisieren. Hole das neue Image."
        } else if let Some(r) = &saved.latest {
            if !engine_update::version::newer(&r.version, &self.version) {
                "Du hast schon die neueste Version."
            } else if failed(&r.version) {
                "Diese Version ist beim letzten Mal nicht gestartet. Warte auf die nächste Version."
            } else {
                return None;
            }
        } else {
            "Es ist noch keine Version bekannt. Prüfe zuerst auf Updates."
        };
        Some(UpdateError::Refused(why.into()))
    }

    /// Takes the one place for an update; `None` while another one runs.
    fn claim(&self) -> Option<Claim> {
        let mut p = lock(&self.progress);
        if p.is_some() {
            return None;
        }
        *p = Some(UpdateProgress {
            phase: "downloading",
            done: 0,
            total: 0,
        });
        Some(Claim {
            progress: Arc::clone(&self.progress),
            keep: false,
        })
    }

    /// The whole update: download and verify, snapshot the database, then end the process so that
    /// the launcher starts the new version. While one runs, this changes nothing.
    pub async fn run(&self) -> Result<UpdateView, UpdateError> {
        if let Some(e) = self.refusal() {
            return Err(e);
        }
        if let Some(claim) = self.claim() {
            self.update(self.asked_now(), claim).await?;
        }
        Ok(self.current_view())
    }

    /// Somebody pressed the button. While people play it is fetched and checked, and the restart
    /// waits for them.
    fn asked_now(&self) -> Asked {
        let busy = (self.playing_now)();
        self.set_flag(KEY_WHEN_FREE, busy);
        if busy { Asked::WhenFree } else { Asked::Now }
    }

    /// The button: [`Updates::run`] in the background, because it can take longer than a request
    /// may. What goes wrong later is in the view.
    fn start(self: &Arc<Self>) -> Result<UpdateView, UpdateError> {
        if let Some(e) = self.refusal() {
            return Err(e);
        }
        if let Some(claim) = self.claim() {
            let (me, asked) = (Arc::clone(self), self.asked_now());
            tokio::spawn(async move {
                let _ = me.update(asked, claim).await;
            });
        }
        Ok(self.current_view())
    }

    async fn update(&self, asked: Asked, claim: Claim) -> Result<(), UpdateError> {
        let done = self.steps(asked, claim).await;
        if let Err(UpdateError::Refused(why) | UpdateError::Failed(why)) = &done {
            tracing::error!("the update did not happen: {why}");
        }
        done
    }

    /// Does the restart have to wait?
    fn waits(&self, asked: Asked) -> bool {
        match asked {
            Asked::Night => self.auto_wait().is_some(),
            // Taken back meanwhile: no restart either.
            Asked::WhenFree => !self.when_free() || (self.playing)(),
            Asked::Now => (self.playing_now)() && self.set_flag(KEY_WHEN_FREE, true),
        }
    }

    /// Looks again after the download and after the snapshot (both can take long) whether the
    /// restart still suits; if not, the download stays and the next look goes on from there.
    async fn steps(&self, asked: Asked, mut claim: Claim) -> Result<(), UpdateError> {
        let _one = self.busy.lock().await;
        let mut saved = self.saved();
        *lock(&self.trouble) = None;
        if saved.problem.take().is_some() {
            saved.needs_image = None;
            self.save(&saved);
        }
        // Already downloaded and still good (a second press, or a restart that did not happen)?
        let latest = saved.latest.as_ref().map(|r| r.version.clone());
        let have = match (latest, self.key) {
            (Some(v), Some(k)) => {
                claim.phase("checking");
                let (layout, image) = (self.layout.clone(), self.image.clone());
                tokio::task::spawn_blocking(move || {
                    store::verify_dir(&layout, &v, &k, &image, platform())
                        .is_ok()
                        .then_some(v)
                })
                .await
                .unwrap_or_default()
            }
            _ => None,
        };
        let version = match have {
            Some(v) => v,
            None => self.fetch_release(&saved, &claim).await?,
        };
        let waits = || {
            let w = self.waits(asked);
            if w {
                tracing::info!(version = %version, "update: downloaded, waiting for a quiet moment");
            }
            w
        };
        if waits() {
            return Ok(());
        }
        claim.phase("checking");
        let bin = self
            .layout
            .version_dir(&version)
            .map(|d| d.join(store::BINARY));
        let (probe, v) = (Arc::clone(&self.probe), version.clone());
        let runs = tokio::task::spawn_blocking(move || bin.is_some_and(|b| probe(&b, &v))).await;
        if !runs.unwrap_or(false) {
            return Err(self.refuse("can_not_run", None));
        }
        // The snapshot the launcher puts back when this version does not start. This one shows
        // that a copy works while the server still runs; `hand_over` replaces it with the last one.
        if !self.has_room(0) {
            return Err(self.refuse("no_space", None));
        }
        claim.phase("saving");
        let (store_db, cfg, now) = (self.store.clone(), self.cfg.clone(), self.clock.now_secs());
        let v = version.clone();
        let snap = tokio::task::spawn_blocking(move || {
            dbsafe::backup_pre_update(&store_db, &cfg, now, &v)
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .map_err(|e| self.no_copy(&e))?;
        let name = snap
            .file
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .ok_or_else(|| self.no_copy("snapshot name"))?;
        if waits() {
            return Ok(());
        }
        // The wait is over. Left standing it would start the same update again after every rollback.
        if self.when_free() && !self.set_flag(KEY_WHEN_FREE, false) {
            return Err(self.no_copy("the database takes no change"));
        }
        let mut saved = self.saved();
        saved.tried = Some(Tried {
            version: version.clone(),
            at: self.clock.now_ms(),
        });
        self.save(&saved);
        let dir = self
            .layout
            .version_dir(&version)
            .ok_or_else(|| self.no_copy("version dir"))?;
        // The version folder does not name the copy yet: people still use the server, and a power cut
        // now must not make this copy the last word. `hand_over` does it, after the last change.
        let _ = std::fs::remove_file(dir.join(store::SNAPSHOT));
        // Somebody went back from it and wants it again: the launcher has to know that.
        if let Some(at) = State::load(&self.layout).left_at(&version) {
            store::write_atomic(&dir.join(store::AGAIN), at.to_string().as_bytes(), 0o644)
                .map_err(|e| self.no_copy(&e.to_string()))?;
        }
        store::write_atomic(&self.layout.restart_file(), version.as_bytes(), 0o644)
            .map_err(|e| self.no_copy(&e.to_string()))?;
        *lock(&self.armed) = Some((dir, name));
        claim.phase("restarting");
        claim.keep = true;
        tracing::warn!(version = %version, "update downloaded and checked, the server restarts");
        let restart = Arc::clone(&self.restart);
        let _ = std::thread::Builder::new()
            .name("update-restart".into())
            .spawn(move || {
                // The page can still read that the restart comes.
                std::thread::sleep(Duration::from_millis(1500));
                restart();
            });
        Ok(())
    }

    fn no_copy(&self, why: &str) -> UpdateError {
        tracing::error!("the copy of the database before the update failed: {why}");
        self.refuse("backup_failed", None)
    }

    /// After the database is closed, before the process ends for an update: the copy for a rollback
    /// is made again, so that it holds everything people did until now. Without it there is no
    /// update: the old version starts again and shows why.
    pub fn hand_over(&self) {
        let Some((dir, name)) = lock(&self.armed).take() else {
            return;
        };
        let marker = dir.join(store::SNAPSHOT);
        let over = AtomicBool::new(false);
        let done = std::thread::scope(|s| {
            // Signs of life for the launcher: a large database takes a while.
            s.spawn(|| {
                let mut n = 0u32;
                while !over.load(Ordering::SeqCst) {
                    if n.is_multiple_of(50) {
                        let _ = std::fs::File::options()
                            .write(true)
                            .open(self.layout.restart_file())
                            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
                    }
                    n += 1;
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let done = dbsafe::refresh_pre_update(&self.cfg, &name).and_then(|()| {
                // Written after the last change of the database: the launcher compares the times.
                store::write_atomic(&marker, name.as_bytes(), 0o644).map_err(|e| e.to_string())
            });
            over.store(true, Ordering::SeqCst);
            done
        });
        if let Err(why) = done {
            tracing::error!("the last copy of the database failed, no update: {why}");
            let _ = std::fs::remove_file(&marker);
            let _ = store::write_atomic(&self.layout.problem_file(), b"backup_failed", 0o644);
        }
    }

    /// Takes over what the last process could not write into the closed database.
    fn absorb_problem(&self) {
        let file = self.layout.problem_file();
        if std::fs::read(&file).is_ok_and(|b| b == b"backup_failed") {
            let mut saved = self.saved();
            saved.problem = Some("backup_failed".into());
            self.save(&saved);
        }
        let _ = std::fs::remove_file(file);
    }

    /// Why the automatic update does not run now; `None` when it may. Automatic updates run only
    /// at night (the window), with nobody playing, for a release at least three days old, and
    /// never for a release that was refused or did not start; `run` makes the database snapshot
    /// first.
    fn auto_wait(&self) -> Option<&'static str> {
        let saved = self.saved();
        let latest = saved.latest.as_ref()?;
        if !self.launcher || self.key.is_none() {
            return Some("unavailable");
        }
        if !self.check_enabled() || self.source().is_none() {
            return Some("off");
        }
        // The owner has not signed it yet.
        if !latest.is_signed() {
            return Some("unavailable");
        }
        // The server restarted for it and is still the old one.
        if saved.tried.as_ref().is_some_and(|t| {
            t.version == latest.version && self.clock.now_ms() - t.at < AUTO_AGAIN_MS
        }) {
            return Some("blocked");
        }
        let state = State::load(&self.layout);
        // Whoever went back from it decides alone when it comes again.
        if state.left_at(&latest.version).is_some() {
            return Some(store::GONE_BACK);
        }
        if saved.problem.is_some() || state.is_bad(&latest.version) {
            return Some("blocked");
        }
        let now = i64::try_from(self.clock.now_secs()).unwrap_or(0);
        if latest.published_at <= 0 || now - latest.published_at < AUTO_MIN_AGE_SECS {
            return Some("too_new");
        }
        let local = now + i64::from((self.offset)(now));
        let minute = u32::try_from(local.rem_euclid(86_400) / 60).unwrap_or(0);
        if !(self.window)().contains(minute) {
            return Some("waiting_for_night");
        }
        if (self.playing)() {
            return Some("playing");
        }
        if (self.scanning)() {
            return Some("busy");
        }
        None
    }

    /// One look at the automatic switch: runs the update when everything allows it. Returns true
    /// when the update was started.
    pub async fn auto_tick(&self) -> bool {
        if !self.auto_enabled() || self.auto_wait_view().is_some() {
            return false;
        }
        let Some(claim) = self.claim() else {
            return false;
        };
        tracing::info!("automatic update: the conditions hold, updating now");
        self.update(Asked::Night, claim).await.is_ok() && self.layout.restart_file().is_file()
    }

    /// One look at an update that waits for people to finish. Returns true when it was started.
    pub async fn free_tick(&self) -> bool {
        if !self.when_free() {
            return false;
        }
        // Nothing to install any more, or nothing that can be installed: a newer image came.
        if self.refusal().is_some() {
            self.set_flag(KEY_WHEN_FREE, false);
            return false;
        }
        if (self.playing)() {
            return false;
        }
        let Some(claim) = self.claim() else {
            return false;
        };
        tracing::info!("nobody plays any more, updating now");
        self.update(Asked::WhenFree, claim).await.is_ok() && self.layout.restart_file().is_file()
    }

    /// Takes back an update that waits.
    fn cancel(&self) {
        self.set_flag(KEY_WHEN_FREE, false);
    }

    /// `auto_wait` for a newer version only (nothing to wait for otherwise: the answer is `Some`).
    fn auto_wait_view(&self) -> Option<&'static str> {
        let saved = self.saved();
        let newer = saved
            .latest
            .as_ref()
            .is_some_and(|r| engine_update::version::newer(&r.version, &self.version));
        if !newer {
            return Some("none");
        }
        self.auto_wait()
    }

    /// The loop: the first look ten minutes after start (or when a day has passed since the last
    /// one), then every 24 hours, spread by up to an hour.
    pub fn spawn(self: &Arc<Self>) {
        let free = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if free.free_tick().await {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            }
        });
        let auto = Arc::clone(self);
        tokio::spawn(async move {
            // Every five minutes: is it night, quiet, and a settled release waiting?
            let mut tick = tokio::time::interval(Duration::from_secs(300));
            loop {
                tick.tick().await;
                if auto.auto_tick().await {
                    // The restart follows; no second try meanwhile.
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            }
        });
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut wait = {
                let last = me.saved().checked_at;
                let since =
                    Duration::from_millis(u64::try_from(me.clock.now_ms() - last).unwrap_or(0));
                if last > 0 {
                    Duration::from_secs(24 * 3600)
                        .saturating_sub(since)
                        .max(Duration::from_secs(600))
                } else {
                    Duration::from_secs(600)
                }
            };
            loop {
                tokio::time::sleep(wait).await;
                me.check(false).await;
                let spread = rand::random_range(0..=7200u64);
                wait = Duration::from_secs(24 * 3600 - 3600 + spread);
            }
        });
    }
}

/// The launcher watches the first start of a new version: when `SWIFTLY_READY_FILE` is set, the
/// engine writes its version and its schema number there once it serves.
pub fn mark_ready() {
    if let Some(p) = std::env::var_os("SWIFTLY_READY_FILE") {
        let p = std::path::Path::new(&p);
        let text = format!("{} {}", crate::VERSION, engine_db::schema_version());
        // On a full disk an empty file may still fit; without any the launcher would go back.
        if store::write_atomic(p, text.as_bytes(), 0o644).is_err() {
            let _ = std::fs::File::create(p);
        }
    }
}

enum Fetched {
    Same,
    List { body: Vec<u8>, etag: Option<String> },
}

/// The API's view of the service (the router holds an `Arc<dyn UpdateHost>`).
pub struct Handle(pub Arc<Updates>);

impl UpdateHost for Handle {
    fn view(&self) -> UpdateView {
        self.0.current_view()
    }

    fn set(&self, check: Option<bool>, auto: Option<bool>) -> UpdateView {
        if let Some(c) = check {
            self.0.set_flag(KEY_CHECK, c);
        }
        if let Some(a) = auto {
            self.0.set_flag(KEY_AUTO, a);
        }
        self.0.current_view()
    }

    fn cancel(&self) -> UpdateView {
        self.0.cancel();
        self.0.current_view()
    }

    fn check_now(&self) -> Fut<UpdateView> {
        let me = Arc::clone(&self.0);
        Box::pin(async move { me.check(true).await })
    }

    fn run(&self) -> Fut<Result<UpdateView, UpdateError>> {
        let me = Arc::clone(&self.0);
        Box::pin(async move { me.start() })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicUsize;

    use axum::Router;
    use axum::extract::State;
    use axum::routing::get;
    use ed25519_dalek::{Signer, SigningKey};
    use engine_db::DbOptions;
    use engine_update::manifest::{Asset, hex, sha256_hex};

    use super::*;
    use crate::clock::{FakeClock, SystemClock};

    type Files = Arc<std::sync::Mutex<BTreeMap<String, Vec<u8>>>>;

    struct Rig {
        _tmp: tempfile::TempDir,
        updates: Arc<Updates>,
        files: Files,
        restarts: Arc<AtomicUsize>,
        cfg: Config,
        store: Store,
        base: String,
        playing: Arc<AtomicBool>,
        /// Somebody starts to play while the files are fetched.
        play_on_download: Arc<AtomicBool>,
        /// Milliseconds every file takes.
        slow: Arc<std::sync::atomic::AtomicU64>,
        busy: Arc<AtomicBool>,
    }

    fn signing() -> (SigningKey, [u8; 32]) {
        let sk = SigningKey::from_bytes(&[11u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        (sk, pk)
    }

    /// Puts a release (manifest, signature, binary) into the fake server's files.
    fn publish(
        files: &Files,
        sk: &SigningKey,
        version: &str,
        min_image: &str,
        binary: &[u8],
        served: &[u8],
    ) {
        let m = Manifest {
            schema: 1,
            product: engine_update::manifest::PRODUCT.into(),
            version: version.into(),
            min_image: min_image.into(),
            assets: BTreeMap::from([(
                platform().to_owned(),
                Asset {
                    name: "engine-bin".into(),
                    sha256: sha256_hex(binary),
                    size: served.len().max(binary.len()) as u64,
                },
            )]),
        };
        let bytes = serde_json::to_vec(&m).unwrap();
        let mut f = files.lock().unwrap();
        f.insert(
            "manifest.json.sig".into(),
            hex(&sk.sign(&bytes).to_bytes()).into_bytes(),
        );
        f.insert("manifest.json".into(), bytes);
        f.insert("engine-bin".into(), served.to_vec());
    }

    async fn rig(image: &str, launcher: bool) -> Rig {
        rig_at(image, launcher, Arc::new(SystemClock)).await
    }

    async fn rig_at(image: &str, launcher: bool, clock: Arc<dyn Clock>) -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        std::fs::create_dir_all(config.join("backups")).unwrap();
        let files: Files = Arc::default();
        let (playing, busy) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let play_on_download = Arc::new(AtomicBool::new(false));
        let (p3, d3) = (Arc::clone(&playing), Arc::clone(&play_on_download));
        let slow = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let s3 = Arc::clone(&slow);
        let app = Router::new()
            .fallback(get(
                move |State(f): State<Files>, uri: axum::http::Uri| async move {
                    if d3.load(Ordering::SeqCst) {
                        p3.store(true, Ordering::SeqCst);
                    }
                    tokio::time::sleep(Duration::from_millis(s3.load(Ordering::SeqCst))).await;
                    // A lookup in memory, no file system behind it.
                    uri.path()
                        .strip_prefix("/files/")
                        .and_then(|n| f.lock().unwrap().get(n).cloned())
                        .ok_or(axum::http::StatusCode::NOT_FOUND)
                },
            ))
            .with_state(Arc::clone(&files));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(l, app).await;
        });
        let cfg = Config {
            config_dir: config.clone(),
            update_source: Some(format!("{base}/releases")),
            ..Config::default()
        };
        let store = Store::open(&config.join("engine.db"), DbOptions::default()).unwrap();
        let restarts = Arc::new(AtomicUsize::new(0));
        let r2 = Arc::clone(&restarts);
        let (p2, b2) = (Arc::clone(&playing), Arc::clone(&busy));
        let p4 = Arc::clone(&playing);
        let (_, pk) = signing();
        let updates = Updates::new(
            store.clone(),
            cfg.clone(),
            clock,
            Wiring {
                playing: Arc::new(move || p2.load(Ordering::SeqCst)),
                playing_now: Arc::new(move || p4.load(Ordering::SeqCst)),
                scanning: Arc::new(move || b2.load(Ordering::SeqCst)),
                offset: Box::new(|_| 0),
                window: Arc::new(|| Window::parse("03:00-05:00").unwrap()),
                probe: Arc::new(|_, _| true),
                announce: Arc::new(|_| {}),
                restart: Arc::new(move || {
                    r2.fetch_add(1, Ordering::SeqCst);
                }),
                key: Some(pk),
                image: image.to_owned(),
                launcher,
            },
            "0.1.0",
        );
        Rig {
            _tmp: tmp,
            updates,
            files,
            restarts,
            cfg,
            store,
            base,
            playing,
            play_on_download,
            slow,
            busy,
        }
    }

    /// The list the check reads: one release with the files the fake server holds.
    fn seed_latest(r: &Rig, version: &str) {
        seed_published(r, version, 0);
    }

    fn seed_published(r: &Rig, version: &str, published_at: i64) {
        let files: Vec<engine_update::releases::ReleaseFile> = r
            .files
            .lock()
            .unwrap()
            .iter()
            .map(|(n, b)| engine_update::releases::ReleaseFile {
                name: n.clone(),
                url: format!("{}/files/{n}", r.base),
                size: b.len() as u64,
            })
            .collect();
        let saved = Saved {
            latest: Some(Release {
                version: version.into(),
                page: String::new(),
                published_at,
                files,
                notes: vec![],
            }),
            ok: true,
            checked_at: 1,
            ..Saved::default()
        };
        r.updates.save(&saved);
    }

    fn versions(r: &Rig) -> Vec<String> {
        Layout::new(&r.cfg.config_dir).versions()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_button_downloads_verifies_snapshots_and_restarts() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(
            &r.files,
            &sk,
            "0.2.0",
            "0.1.0",
            b"new engine",
            b"new engine",
        );
        seed_latest(&r, "0.2.0");
        // Some data that must survive.
        SettingRepo::set(&r.store, "probe", serde_json::json!("kept"), 1).unwrap();

        let view = r.updates.run().await.expect("update runs");
        assert_eq!(view.state, "outdated");
        assert_eq!(versions(&r), vec!["0.2.0".to_owned()]);
        let layout = Layout::new(&r.cfg.config_dir);
        let dir = layout.version_dir("0.2.0").unwrap();
        assert_eq!(
            std::fs::read(dir.join(store::BINARY)).unwrap(),
            b"new engine"
        );
        // The first snapshot is there, but nothing names it as long as people use the server.
        assert_eq!(snapshots(&r), 1);
        assert!(!dir.join(store::SNAPSHOT).exists());
        // The restart is asked for after the answer, and the launcher is told it is on purpose.
        assert!(layout.restart_file().is_file());
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
        assert_eq!(
            SettingRepo::get(&r.store, "probe").unwrap().unwrap(),
            "kept"
        );
        // No leftovers of the download.
        assert!(std::fs::read_dir(&layout.root).unwrap().flatten().all(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            !n.starts_with(".partial") && !n.ends_with(".tmp")
        }));
        // A second press reuses the verified download.
        assert!(r.updates.run().await.is_ok());
        assert_eq!(versions(&r).len(), 1);
        // The database is closed: now the copy is the last word. It opens and holds the data.
        r.store.db().close();
        r.updates.hand_over();
        let snap = std::fs::read_to_string(dir.join(store::SNAPSHOT)).unwrap();
        assert!(snap.starts_with("pre-update-0.2.0-"), "{snap}");
        let copy = Store::open(&r.cfg.backup_dir().join(&snap), DbOptions::default()).unwrap();
        assert_eq!(
            SettingRepo::get(&copy, "probe").unwrap(),
            Some(serde_json::json!("kept"))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wrong_signature_is_refused_and_nothing_is_kept() {
        let r = rig("0.1.0", true).await;
        let other = SigningKey::from_bytes(&[12u8; 32]);
        publish(&r.files, &other, "0.2.0", "0.1.0", b"evil", b"evil");
        seed_latest(&r, "0.2.0");
        let err = r.updates.run().await.expect_err("refused");
        assert!(matches!(err, UpdateError::Refused(_)), "{err:?}");
        assert!(versions(&r).is_empty());
        assert!(!Layout::new(&r.cfg.config_dir).restart_file().exists());
        let v = r.updates.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("bad_signature")));
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_file_fails_the_checksum() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        // Same length as the real file, other content.
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"real file", b"fake file");
        seed_latest(&r, "0.2.0");
        let err = r.updates.run().await.expect_err("refused");
        assert!(matches!(err, UpdateError::Refused(_)));
        assert!(versions(&r).is_empty());
        assert_eq!(r.updates.current_view().reason, Some("bad_hash"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_release_that_needs_a_newer_image_says_so() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.2.0", b"x", b"x");
        seed_latest(&r, "0.2.0");
        assert!(r.updates.run().await.is_err());
        let v = r.updates.current_view();
        assert_eq!(v.state, "needs_image");
        assert_eq!(v.needs_image.as_deref(), Some("0.2.0"));
        assert!(versions(&r).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_the_launcher_or_a_newer_version_nothing_happens() {
        let r = rig("0.1.0", false).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"x", b"x");
        seed_latest(&r, "0.2.0");
        assert!(r.updates.run().await.is_err());
        assert!(versions(&r).is_empty());

        let r = rig("0.1.0", true).await;
        publish(&r.files, &sk, "0.1.0", "0.1.0", b"x", b"x");
        seed_latest(&r, "0.1.0");
        assert!(r.updates.run().await.is_err());
        assert!(hex(&[1]).len() == 2);
    }

    /// 2026-12-21 12:00:00 UTC.
    const NOON: u64 = 1_797_854_400;
    const DAY: u64 = 86_400;

    #[tokio::test(flavor = "multi_thread")]
    async fn automatic_updates_wait_for_night_quiet_and_a_settled_release() {
        let clock = Arc::new(FakeClock::new(NOON));
        let r = rig_at("0.1.0", true, Arc::clone(&clock) as Arc<dyn Clock>).await;
        let (sk, _) = signing();
        publish(
            &r.files,
            &sk,
            "0.2.0",
            "0.1.0",
            b"new engine",
            b"new engine",
        );
        // Released 4 days ago: old enough.
        seed_published(&r, "0.2.0", i64::try_from(NOON - 4 * DAY).unwrap());

        // The switch is off by default: nothing happens, nothing is promised.
        assert!(!r.updates.auto_tick().await);
        assert_eq!(r.updates.current_view().auto_wait, None);

        r.updates.set_flag(KEY_AUTO, true);
        // Noon: wait for the night.
        assert_eq!(
            r.updates.current_view().auto_wait,
            Some("waiting_for_night")
        );
        assert!(!r.updates.auto_tick().await);
        // 03:30 next day, but somebody plays.
        clock.advance(15 * 3600 + 30 * 60);
        r.playing.store(true, Ordering::SeqCst);
        assert_eq!(r.updates.current_view().auto_wait, Some("playing"));
        assert!(!r.updates.auto_tick().await);
        // Quiet, but a scan runs.
        r.playing.store(false, Ordering::SeqCst);
        r.busy.store(true, Ordering::SeqCst);
        assert!(!r.updates.auto_tick().await);
        assert!(versions(&r).is_empty() && r.restarts.load(Ordering::SeqCst) == 0);
        // Quiet and idle: it runs, with a backup first.
        r.busy.store(false, Ordering::SeqCst);
        assert!(r.updates.auto_tick().await);
        assert_eq!(versions(&r), vec!["0.2.0".to_owned()]);
        assert_eq!(snapshots(&r), 1);
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_release_younger_than_three_days_or_without_a_date_is_not_taken() {
        // 03:30 at night.
        let clock = Arc::new(FakeClock::new(NOON + 15 * 3600 + 30 * 60));
        let r = rig_at("0.1.0", true, Arc::clone(&clock) as Arc<dyn Clock>).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"x", b"x");
        r.updates.set_flag(KEY_AUTO, true);
        let now = i64::try_from(clock.now_secs()).unwrap();
        seed_published(&r, "0.2.0", now - 2 * 24 * 3600);
        assert_eq!(r.updates.current_view().auto_wait, Some("too_new"));
        assert!(!r.updates.auto_tick().await);
        seed_published(&r, "0.2.0", 0);
        assert!(!r.updates.auto_tick().await);
        // Exactly three days: old enough.
        seed_published(&r, "0.2.0", now - 3 * 24 * 3600);
        assert_eq!(r.updates.current_view().auto_wait, None);
        assert!(r.updates.auto_tick().await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_release_is_not_retried_every_five_minutes() {
        let clock = Arc::new(FakeClock::new(NOON + 15 * 3600 + 30 * 60));
        let r = rig_at("0.1.0", true, Arc::clone(&clock) as Arc<dyn Clock>).await;
        let other = SigningKey::from_bytes(&[13u8; 32]);
        publish(&r.files, &other, "0.2.0", "0.1.0", b"evil", b"evil");
        r.updates.set_flag(KEY_AUTO, true);
        seed_published(&r, "0.2.0", i64::try_from(NOON - 5 * DAY).unwrap());
        assert!(!r.updates.auto_tick().await, "the signature is wrong");
        assert_eq!(r.updates.current_view().auto_wait, Some("blocked"));
        assert!(!r.updates.auto_tick().await);
        assert!(versions(&r).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn somebody_who_starts_playing_during_the_download_is_not_cut_off() {
        let clock = Arc::new(FakeClock::new(NOON + 15 * 3600 + 30 * 60));
        let r = rig_at("0.1.0", true, Arc::clone(&clock) as Arc<dyn Clock>).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        r.updates.set_flag(KEY_AUTO, true);
        seed_published(&r, "0.2.0", i64::try_from(NOON - 5 * DAY).unwrap());
        r.play_on_download.store(true, Ordering::SeqCst);
        assert!(!r.updates.auto_tick().await);
        let layout = Layout::new(&r.cfg.config_dir);
        let dir = layout.version_dir("0.2.0").unwrap();
        // Downloaded, but no snapshot and no restart.
        assert!(dir.is_dir() && snapshots(&r) == 0);
        assert!(!layout.restart_file().exists());
        // Quiet again: it goes on from there.
        r.play_on_download.store(false, Ordering::SeqCst);
        r.playing.store(false, Ordering::SeqCst);
        assert!(r.updates.auto_tick().await);
        assert!(snapshots(&r) == 1 && layout.restart_file().is_file());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_version_that_did_not_start_is_not_installed_again() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        let layout = Layout::new(&r.cfg.config_dir);
        let mut st = store::State::default();
        st.mark_bad("0.2.0", "not_ready", 1);
        st.save(&layout).unwrap();
        let err = r.updates.run().await.expect_err("refused");
        assert!(matches!(err, UpdateError::Refused(_)), "{err:?}");
        assert!(versions(&r).is_empty() && !layout.restart_file().exists());
        let v = r.updates.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("start_failed")));
    }

    /// 03:30 at night, a settled release 0.2.0, the switch on.
    async fn night_rig() -> Rig {
        let clock = Arc::new(FakeClock::new(NOON + 15 * 3600 + 30 * 60));
        let r = rig_at("0.1.0", true, clock).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        r.updates.set_flag(KEY_AUTO, true);
        seed_published(&r, "0.2.0", i64::try_from(NOON - 5 * DAY).unwrap());
        r
    }

    fn snapshots(r: &Rig) -> usize {
        std::fs::read_dir(r.cfg.backup_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("pre-update-"))
            .count()
    }

    /// The API cuts every request after 30 s: the update goes on without it, one at a time, and
    /// says how far it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_update_outlives_the_request_and_runs_once() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        r.slow.store(500, Ordering::SeqCst);
        let host = Handle(Arc::clone(&r.updates));
        for _ in 0..3 {
            // The request is dropped; pressing again joins the running update.
            let _ = tokio::time::timeout(Duration::from_millis(200), host.run()).await;
        }
        assert!(host.view().progress.is_some(), "it shows that it runs");
        let layout = Layout::new(&r.cfg.config_dir);
        for _ in 0..100 {
            if r.restarts.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
        assert!(layout.restart_file().is_file());
        assert_eq!(snapshots(&r), 1);
    }

    /// What people did while the update was prepared is in the copy that a rollback puts back.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_snapshot_holds_what_was_written_until_the_database_closed() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        r.updates.run().await.unwrap();
        SettingRepo::set(&r.store, "probe", serde_json::json!("late"), 1).unwrap();
        r.store.db().close();
        r.updates.hand_over();
        let dir = Layout::new(&r.cfg.config_dir).version_dir("0.2.0").unwrap();
        let name = std::fs::read_to_string(dir.join(store::SNAPSHOT)).unwrap();
        let copy = Store::open(&r.cfg.backup_dir().join(name), DbOptions::default()).unwrap();
        assert_eq!(
            SettingRepo::get(&copy, "probe").unwrap(),
            Some(serde_json::json!("late"))
        );
    }

    /// A power cut before the database is closed: nothing says yet that the copy is the last word,
    /// so the old version goes on and nobody's progress is lost.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_copy_counts_only_after_the_database_is_closed() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        r.updates.run().await.unwrap();
        let dir = Layout::new(&r.cfg.config_dir).version_dir("0.2.0").unwrap();
        assert!(!dir.join(store::SNAPSHOT).exists());
        r.store.db().close();
        r.updates.hand_over();
        assert!(dir.join(store::SNAPSHOT).is_file());
    }

    /// The last copy fails: no update, the old version comes back and says why.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_the_last_copy_there_is_no_update() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        r.updates.run().await.unwrap();
        r.store.db().close();
        std::fs::remove_dir_all(r.cfg.backup_dir()).unwrap();
        r.updates.hand_over();
        let dir = Layout::new(&r.cfg.config_dir).version_dir("0.2.0").unwrap();
        assert!(!dir.join(store::SNAPSHOT).exists());
        std::fs::create_dir_all(r.cfg.backup_dir()).unwrap();
        let next = again(&r, "0.1.0").await;
        let v = next.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("backup_failed")));
    }

    /// The same folder after a restart of the server.
    async fn again(r: &Rig, image: &str) -> Arc<Updates> {
        again_with(r, r.cfg.clone(), image)
    }

    fn again_with(r: &Rig, cfg: Config, image: &str) -> Arc<Updates> {
        let (_, pk) = signing();
        Updates::new(
            Store::open(&r.cfg.db_path(), DbOptions::default()).unwrap(),
            cfg,
            Arc::clone(&r.updates.clock),
            Wiring {
                playing: Arc::new(|| false),
                playing_now: Arc::new(|| false),
                scanning: Arc::new(|| false),
                offset: Box::new(|_| 0),
                window: Arc::new(|| Window::parse("03:00-05:00").unwrap()),
                probe: Arc::new(|_, _| true),
                announce: Arc::new(|_| {}),
                restart: Arc::new(|| {}),
                key: Some(pk),
                image: image.to_owned(),
                launcher: true,
            },
            "0.1.0",
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn automatic_updates_stop_with_the_version_check() {
        let r = night_rig().await;
        r.updates.set_flag(KEY_CHECK, false);
        assert!(!r.updates.auto_tick().await);
        assert!(versions(&r).is_empty());
    }

    /// A copy that fails is shown and not tried again all night.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_snapshot_is_shown_and_blocks_the_automatic_update() {
        let r = night_rig().await;
        std::fs::remove_dir_all(r.cfg.backup_dir()).unwrap();
        std::fs::write(r.cfg.backup_dir(), b"in the way").unwrap();
        assert!(!r.updates.auto_tick().await);
        let v = r.updates.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("backup_failed")));
        assert_eq!(v.auto_wait, Some("blocked"));
        // The way is free again, but not five minutes later.
        std::fs::remove_file(r.cfg.backup_dir()).unwrap();
        std::fs::create_dir_all(r.cfg.backup_dir()).unwrap();
        assert!(!r.updates.auto_tick().await);
        // A press may try at once.
        assert!(r.updates.run().await.is_ok());
    }

    /// The old version is back without a word from the launcher (the new one was refused, or it
    /// reports another number): not again five minutes later.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_automatic_update_that_led_nowhere_is_not_repeated_at_once() {
        let r = night_rig().await;
        assert!(r.updates.auto_tick().await);
        let next = again(&r, "0.1.0").await;
        assert!(!next.auto_tick().await);
        assert_eq!(next.current_view().auto_wait, Some("blocked"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refusal_ends_when_its_cause_is_gone() {
        let r = night_rig().await;
        let mut s = r.updates.saved();
        s.problem = Some("needs_image".into());
        s.needs_image = Some("0.1.5".into());
        r.updates.save(&s);
        assert_eq!(r.updates.current_view().state, "needs_image");
        // The new image is here.
        let next = again(&r, "0.1.5").await;
        let v = next.current_view();
        assert_eq!(
            (v.state, v.needs_image, v.auto_wait),
            ("outdated", None, None)
        );
        // A broken file may have been replaced: the next daily look allows another try.
        s.problem = Some("bad_hash".into());
        s.needs_image = None;
        r.updates.save(&s);
        assert_eq!(r.updates.current_view().auto_wait, Some("blocked"));
        r.updates.check(false).await;
        assert_eq!(r.updates.current_view().auto_wait, None);
    }

    /// Not enough room for the program and the copies of the database: said before the download.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_room_nothing_is_downloaded() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        let cfg = Config {
            min_free_mb: 1 << 40,
            ..r.cfg.clone()
        };
        let tight = Rig {
            updates: again_with(&r, cfg, "0.1.0"),
            ..r
        };
        assert!(tight.updates.run().await.is_err());
        let v = tight.updates.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("no_space")));
        assert!(versions(&tight).is_empty() && snapshots(&tight) == 0);
    }

    /// It failed because of something that passes: shown as that, and a press tries again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_postponed_version_can_be_installed_again() {
        let r = rig("0.1.0", true).await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0", "0.1.0", b"new", b"new");
        seed_latest(&r, "0.2.0");
        let st = store::State {
            postponed: Some(store::Bad {
                version: "0.2.0".into(),
                reason: "postponed".into(),
                at: 1,
            }),
            ..store::State::default()
        };
        st.save(&Layout::new(&r.cfg.config_dir)).unwrap();
        let v = r.updates.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("start_postponed")));
        assert!(r.updates.run().await.is_ok());
    }

    /// Somebody went back from it on purpose: no failure, the button installs it again, the night
    /// does not.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_version_left_on_purpose_is_no_failure_and_only_the_button_takes_it() {
        let r = night_rig().await;
        let layout = Layout::new(&r.cfg.config_dir);
        let mut st = store::State::default();
        st.mark_bad("0.2.0", "gone_back", 1);
        st.save(&layout).unwrap();
        let v = r.updates.current_view();
        assert_eq!((v.state, v.reason), ("outdated", Some("gone_back")));
        assert_eq!(v.failed_version, None);
        assert_eq!(v.auto_wait, Some("gone_back"));
        assert!(!r.updates.auto_tick().await);
        assert!(versions(&r).is_empty());
        assert!(r.updates.run().await.is_ok());
        assert_eq!(versions(&r), vec!["0.2.0".to_owned()]);
    }

    /// Nobody knows whether this is the newest version when the look for it fails.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_look_never_says_current() {
        let r = rig("0.1.0", true).await;
        seed_latest(&r, "0.1.0");
        assert_eq!(r.updates.current_view().state, "current");
        let v = r.updates.check(false).await;
        assert_eq!((v.state, v.reason), ("unknown", Some("check_failed")));
    }

    /// The owner moved from the beta image to the stable one: the beta it knew is no offer any
    /// more, and the next look asks for the whole list again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stable_server_never_takes_a_beta_it_knew() {
        let r = night_rig().await;
        let (sk, _) = signing();
        publish(&r.files, &sk, "0.2.0-beta.1", "0.1.0", b"new", b"new");
        seed_published(&r, "0.2.0-beta.1", i64::try_from(NOON - 5 * DAY).unwrap());
        let stored = SettingRepo::get(&r.store, KEY_STATE).unwrap().unwrap();
        // The beta itself, and a stable version that a beta server had stored.
        for (version, betas) in [("0.2.0-beta.1", false), ("0.2.0", true)] {
            let mut raw = stored.clone();
            raw["latest"]["version"] = version.into();
            raw["betas"] = betas.into();
            raw["etag"] = "old".into();
            SettingRepo::set(&r.store, KEY_STATE, raw, 1).unwrap();
            assert_eq!(r.updates.saved().etag, None);
            let v = r.updates.current_view();
            assert_eq!((v.state, v.latest), ("unknown", None));
            assert!(!r.updates.auto_tick().await);
            assert!(r.updates.run().await.is_err());
            assert!(versions(&r).is_empty());
        }
    }

    async fn offered(r: &Rig) {
        let (sk, _) = signing();
        publish(
            &r.files,
            &sk,
            "0.2.0",
            "0.1.0",
            b"new engine",
            b"new engine",
        );
        seed_latest(r, "0.2.0");
    }

    /// Lets the started update come to its end.
    async fn settled(r: &Rig) {
        for _ in 0..200 {
            let p = r.updates.current_view().progress;
            if p.is_none_or(|p| p.phase == "restarting") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the update does not end");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn while_somebody_watches_it_is_fetched_and_installed_afterwards() {
        let r = rig("0.1.0", true).await;
        offered(&r).await;
        r.playing.store(true, Ordering::SeqCst);
        let v = r.updates.start().expect("accepted");
        assert!(v.when_free && v.playing);
        settled(&r).await;
        assert_eq!(versions(&r), ["0.2.0"], "fetched ahead");
        assert!(!r.updates.free_tick().await, "still watched");
        assert!(r.updates.current_view().when_free);
        assert_eq!(snapshots(&r), 0);
        r.playing.store(false, Ordering::SeqCst);
        assert!(r.updates.free_tick().await);
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
        // The server that comes back, whichever it is, does not begin again by itself.
        assert!(!r.updates.current_view().when_free);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_waiting_update_can_be_taken_back_and_ends_with_a_refusal() {
        let r = rig("0.1.0", true).await;
        offered(&r).await;
        r.playing.store(true, Ordering::SeqCst);
        r.updates.start().expect("accepted");
        settled(&r).await;
        r.updates.cancel();
        r.playing.store(false, Ordering::SeqCst);
        assert!(!r.updates.free_tick().await);
        // A refusal: the wait ends, nobody tries again every few seconds.
        let (_, other) = (signing(), SigningKey::from_bytes(&[12u8; 32]));
        publish(&r.files, &other, "0.3.0", "0.1.0", b"x", b"x");
        seed_latest(&r, "0.3.0");
        r.playing.store(true, Ordering::SeqCst);
        r.updates.start().expect("accepted");
        settled(&r).await;
        let v = r.updates.current_view();
        assert_eq!((v.reason, v.when_free), (Some("bad_signature"), false));
        assert!(!v.installable);
        assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn who_begins_to_watch_during_the_download_is_not_cut_off_by_the_button() {
        let r = rig("0.1.0", true).await;
        offered(&r).await;
        r.play_on_download.store(true, Ordering::SeqCst);
        r.updates.run().await.expect("accepted");
        let v = r.updates.current_view();
        assert!(v.when_free && v.progress.is_none());
        assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_program_that_does_not_run_here_never_ends_the_old_one() {
        let r = rig("0.1.0", true).await;
        offered(&r).await;
        // The real question, asked to a file that is no program.
        let real = Updates {
            probe: Arc::new(says_version),
            ..Arc::into_inner(again(&r, "0.1.0").await).unwrap()
        };
        assert!(real.run().await.is_err());
        let v = real.current_view();
        assert_eq!((v.state, v.reason), ("failed", Some("can_not_run")));
        assert_eq!(snapshots(&r), 0);
        assert!(!Layout::new(&r.cfg.config_dir).restart_file().exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_has_to_say_the_version_it_was_fetched_for() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::write(&bin, "#!/bin/sh\necho 0.2.0\n").unwrap();
        assert!(!says_version(&bin, "0.2.0"), "not executable");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(says_version(&bin, "0.2.0"));
        assert!(!says_version(&bin, "0.3.0"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_is_fetched_from_another_address_not_even_over_a_redirect() {
        let r = rig("0.1.0", true).await;
        offered(&r).await;
        let port = r.base.rsplit(':').next().unwrap().to_owned();
        // The same server under another name: it would answer.
        let other = format!("http://localhost:{port}/files/manifest.json");
        let dest = r.cfg.config_dir.join("got");
        assert_eq!(
            r.updates.download(&other, 1024, &dest, None).await,
            Err("download_failed")
        );
        let app = Router::new().fallback(move || async move {
            (axum::http::StatusCode::FOUND, [("location", other)])
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let way = format!("http://{}/x", l.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(l, app).await;
        });
        assert!(r.updates.download(&way, 1024, &dest, None).await.is_err());
        assert!(!dest.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unsigned_release_is_known_but_not_offered() {
        let r = rig("0.1.0", true).await;
        offered(&r).await;
        assert!(r.updates.current_view().installable);
        r.files.lock().unwrap().remove("manifest.json.sig");
        seed_published(&r, "0.2.0", 1);
        r.updates.set_flag(KEY_AUTO, true);
        let v = r.updates.current_view();
        assert_eq!(v.state, "outdated");
        assert!(v.supported && !v.installable);
        assert_eq!(v.auto_wait, Some("unavailable"));
    }
}
