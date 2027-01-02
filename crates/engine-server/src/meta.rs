//! Wires the metadata job into the server: a background worker with its own small runtime, woken
//! after every scan and by a slow timer (which also catches watcher changes). It never touches the
//! API's runtime and never blocks the scanner. Without a TMDB key it still reads NFO files and
//! local images.

use std::any::Any;
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use engine_api_jellyfin::tasks::{TaskFailure, TaskStats};
use engine_domain::{Id, ItemKind, MetaRepo, PosterWishes};
use engine_meta::{BlockingIdentifier, MetaEnv, MetaJob, TmdbClient, Urgency};
use swiftly_net::redact::Secret;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Notify;

use crate::config::variable;
use crate::scanner::LibraryScanner;

const KINDS: [&str; 6] = ["movie", "series", "season", "episode", "album", "artist"];
const BATCH: u32 = 50;
/// Portraits fetched before the worker looks for new titles again.
const PORTRAITS: usize = 20;
/// Titles without a poster asked for at once: the order is looked up again after them.
const POSTERS: u32 = 200;
/// Titles whose other pictures are fetched between two batches of seasons and episodes.
const REST: usize = 25;
/// Titles whose NFO files are read in one go, and how often somebody looks for new ones.
const UNREAD: u32 = 200;
const UNREAD_TICK: Duration = Duration::from_secs(2);
/// Files that could not be read are tried again after every scan, and after this time.
const UNREAD_AGAIN: Duration = Duration::from_secs(3600);
/// Titles named in the task when something is wrong with them.
const UNREAD_LISTED: u32 = 50;
/// Items are refreshed after a week at the earliest.
const REFRESH_MS: i64 = 7 * 24 * 3600 * 1000;
/// Set once the first pass with a TMDB key has run.
const BACKFILL_KEY: &str = "meta.tmdb_backfill";
/// Optional override for the language of TMDB titles and overviews, `de-DE` style. Without it the
/// language follows the server's time zone or locale, so nothing has to be set.
const LANGUAGE_ENV: &str = "SWIFTLY_METADATA_LANGUAGE";
const TICK: Duration = Duration::from_secs(30);
/// `off` stops the MusicBrainz look-ups by name (ids in file tags are still read).
const MUSICBRAINZ_ENV: &str = "SWIFTLY_MUSICBRAINZ";
/// Names looked up per tick: a few, so one pass never holds the metadata loop for long (one
/// request a second, a tick is 30 s).
const MB_BUDGET: u32 = 8;
/// Artists looked at per pass for picture and text (about three requests each).
const PROFILE_BUDGET: u32 = 12;
/// Filled artist pictures that are looked at again per round.
const RENEW_BUDGET: u32 = 2;
/// Artist pictures (and album covers) fetched again per round after the cache was emptied.
const LOST_MUSIC: u32 = 12;

/// Covers of library albums fetched per round.
const NEW_COVERS: u32 = 6;
/// Artists read from outside per round before somebody opens them, about ten requests each.
const WARM_BUDGET: u32 = 2;

/// Where Docker setups keep the TMDB token when `SWIFTLY_TMDB_KEY_FILE` is not set.
const DEFAULT_KEY_FILE: &str = "/config/tmdb-key";

/// The TMDB v4 read access token: `SWIFTLY_TMDB_KEY`, else the first line of the file `SWIFTLY_TMDB_KEY_FILE`
/// (Docker secret), else `/config/tmdb-key`. Never read from engine.toml, never logged. A v3 key is refused with
/// one warning (it would have to travel in the URL).
pub fn tmdb_key() -> Option<Secret> {
    if let Some(k) = engine_meta::tmdb_key_from_env() {
        return accept_v4(k, "SWIFTLY_TMDB_KEY");
    }
    if let Some(path) = std::env::var_os("SWIFTLY_TMDB_KEY_FILE") {
        return tmdb_key_from_path(Path::new(&path), true);
    }
    tmdb_key_from_path(Path::new(DEFAULT_KEY_FILE), false)
}

/// The key this build ships with, like Seerr ships its own: set at build time by the release
/// build through `SWIFTLY_TMDB_BUILTIN_KEY` (a BuildKit secret, never a file in git or an image
/// layer argument). A build without it has no built-in key and TMDB stays off until the user
/// gives one.
const BUILTIN_KEY: Option<&str> = option_env!("SWIFTLY_TMDB_BUILTIN_KEY");
/// `off` stops the server from using the built-in key (then TMDB is on only with your own key).
const BUILTIN_SWITCH_ENV: &str = "SWIFTLY_TMDB_BUILTIN";

/// Which key `pick_key` chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// From `SWIFTLY_TMDB_KEY`, the key file or the settings page.
    Own,
    /// The key built into this release.
    BuiltIn,
}

/// The built-in key of this build, unless `SWIFTLY_TMDB_BUILTIN=off`.
pub fn builtin_key() -> Option<Secret> {
    if variable(BUILTIN_SWITCH_ENV) == Some(false) {
        return None;
    }
    builtin_from(BUILTIN_KEY)
}

fn builtin_from(raw: Option<&str>) -> Option<Secret> {
    raw.map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|k| Secret::new(k.to_owned()))
}

/// The one order: a key the user gave (environment or file) first, then the one saved on the
/// settings page, then the built-in one, else none.
pub fn pick_key(
    own: Option<Secret>,
    saved: impl FnOnce() -> Option<Secret>,
    builtin: Option<Secret>,
) -> Option<(Secret, KeySource)> {
    own.or_else(saved)
        .map(|k| (k, KeySource::Own))
        .or_else(|| builtin.map(|k| (k, KeySource::BuiltIn)))
}

/// Whether TMDB runs on the built-in key as soon as no key is saved on the settings page: the
/// release has one and the environment gives none that would come first.
pub fn builtin_is_next(own: Option<&Secret>, builtin: Option<&Secret>) -> bool {
    own.is_none() && builtin.is_some()
}

fn accept_v4(key: Secret, from: &str) -> Option<Secret> {
    if engine_meta::is_v4_token(key.expose()) {
        return Some(key);
    }
    tracing::warn!(
        source = from,
        "the TMDB key is an old v3 key; it still works, but please replace it with the v4 read access token (starts with eyJ, TMDB settings > API > API Read Access Token), which is sent in a header instead of the URL"
    );
    Some(key)
}

/// Reads the key from a file. `required`: a missing file is worth a warning (it was named on purpose).
pub fn tmdb_key_from_path(path: &Path, required: bool) -> Option<Secret> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            if required || e.kind() != std::io::ErrorKind::NotFound {
                // The file name is fine to log; its content never is.
                tracing::warn!(file = %path.display(), error = %e, "TMDB key file can not be read, TMDB is off");
            }
            return None;
        }
    };
    let line = text.lines().next().map(str::trim).unwrap_or("");
    if line.is_empty() {
        tracing::warn!(file = %path.display(), "TMDB key file is empty, TMDB is off");
        return None;
    }
    accept_v4(Secret::new(line.to_owned()), "the TMDB key file")
}

/// `de-DE` or `de` into TMDB's language and country; anything odd falls back to `en-US`.
pub(crate) fn language_from(value: Option<&str>) -> (String, String) {
    let ok = |s: &str, n: usize| s.len() == n && s.chars().all(|c| c.is_ascii_alphabetic());
    let mut parts = value.unwrap_or("").trim().split(['-', '_']);
    match (parts.next(), parts.next()) {
        (Some(l), Some(c)) if ok(l, 2) && ok(c, 2) => (l.to_lowercase(), c.to_uppercase()),
        (Some(l), None) if ok(l, 2) => (l.to_lowercase(), l.to_uppercase()),
        _ => ("en".to_owned(), "US".to_owned()),
    }
}

/// Time zone to the language of that country; zones without an entry are left to the locale.
fn language_for_zone(tz: &str) -> Option<&'static str> {
    let city = tz.rsplit('/').next().unwrap_or(tz);
    Some(match city {
        "Berlin" | "Busingen" => "de-DE",
        "Vienna" => "de-AT",
        "Zurich" => "de-CH",
        "Paris" => "fr-FR",
        "Brussels" => "nl-BE",
        "Amsterdam" => "nl-NL",
        "Madrid" => "es-ES",
        "Mexico_City" => "es-MX",
        "Buenos_Aires" => "es-AR",
        "Rome" => "it-IT",
        "Lisbon" => "pt-PT",
        "Sao_Paulo" => "pt-BR",
        "London" => "en-GB",
        "Dublin" => "en-IE",
        "Warsaw" => "pl-PL",
        "Prague" => "cs-CZ",
        "Budapest" => "hu-HU",
        "Stockholm" => "sv-SE",
        "Oslo" => "nb-NO",
        "Copenhagen" => "da-DK",
        "Helsinki" => "fi-FI",
        "Athens" => "el-GR",
        "Istanbul" => "tr-TR",
        "Moscow" => "ru-RU",
        "Kyiv" | "Kiev" => "uk-UA",
        "Tokyo" => "ja-JP",
        "Seoul" => "ko-KR",
        "Shanghai" => "zh-CN",
        "Taipei" => "zh-TW",
        _ => return None,
    })
}

/// The language to ask TMDB for: the override, else the time zone, else the locale, else `None`.
pub(crate) fn detect_language(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    let set = |k: &str| get(k).filter(|v| !v.trim().is_empty());
    if let Some(v) = set(LANGUAGE_ENV) {
        return Some(v);
    }
    if let Some(l) = set("TZ").and_then(|tz| language_for_zone(tz.trim().trim_start_matches(':'))) {
        return Some(l.to_owned());
    }
    for k in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        // `de_DE.UTF-8` to `de_DE`; `C` and `POSIX` say nothing.
        if let Some(v) = set(k) {
            let v = v.split(['.', '@']).next().unwrap_or("").to_owned();
            if v.len() >= 2 && !v.eq_ignore_ascii_case("C") && !v.eq_ignore_ascii_case("POSIX") {
                return Some(v);
            }
        }
    }
    None
}

/// The language in use while nobody chose one.
pub(crate) fn server_language() -> Option<String> {
    detect_language(|k| std::env::var(k).ok())
}

/// `SWIFTLY_METADATA_LANGUAGE` fixes the language from outside.
pub(crate) fn language_is_fixed() -> bool {
    std::env::var(LANGUAGE_ENV).is_ok_and(|v| !v.trim().is_empty())
}

/// Counts of one pass, for the log and the problem list.
#[derive(Default)]
struct Tally {
    online: u32,
    local_only: u32,
    no_match: u32,
    deferred: u32,
    failed: u32,
}

impl Tally {
    /// `None`: the title failed.
    fn count(&mut self, done: Option<&engine_meta::Outcome>) {
        match done {
            None => self.failed += 1,
            Some(engine_meta::Outcome::Updated { online: true, .. }) => self.online += 1,
            Some(engine_meta::Outcome::NoMatch) => self.no_match += 1,
            Some(engine_meta::Outcome::Deferred) => self.deferred += 1,
            Some(_) => self.local_only += 1,
        }
    }
}

/// Keeps the worker's runtime alive; dropping it stops the worker without blocking.
pub struct MetaRuntime(Option<Runtime>);

impl Drop for MetaRuntime {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_background();
        }
    }
}

/// Tells the worker whether anyone is playing (unix ms in); set once the core exists.
type PlayingSource = Arc<std::sync::OnceLock<Box<dyn Fn(i64) -> bool + Send + Sync>>>;

/// Wakes the metadata worker.
#[derive(Clone, Default)]
pub struct MetaWake(
    Arc<Notify>,
    PlayingSource,
    WindowSource,
    Arc<PosterWishes>,
    /// NFO files that could not be read are tried again.
    Arc<AtomicBool>,
);

/// Says whether background work may run now (night window, nobody plays).
type WindowSource = Arc<std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>>;

impl MetaWake {
    pub fn wake(&self) {
        self.4.store(true, Ordering::Relaxed);
        self.0.notify_one();
    }

    /// Where the lists say which titles somebody looks at without a poster.
    pub fn poster_wishes(&self) -> Arc<PosterWishes> {
        Arc::clone(&self.3)
    }

    /// The MusicBrainz look-ups run only while this says yes (the gate's night/idle window).
    pub fn set_window_source(&self, f: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.2.set(Box::new(f));
    }

    /// The worker's one-time picture re-pick waits while this says someone plays.
    pub fn set_playing_source(&self, f: impl Fn(i64) -> bool + Send + Sync + 'static) {
        let _ = self.1.set(Box::new(f));
    }
}

/// Pause between two items of the one-time picture re-pick, and how often it looks again while
/// someone plays.
const REPICK_GAP: Duration = Duration::from_millis(400);
const REPICK_PLAYING_POLL: Duration = Duration::from_secs(20);

/// A scanner that wakes the metadata worker after every scan it finishes.
pub struct WakingScanner {
    pub inner: Arc<dyn LibraryScanner>,
    pub wake: MetaWake,
}

impl LibraryScanner for WakingScanner {
    fn reachable(&self, folder: &std::path::Path) -> bool {
        self.inner.reachable(folder)
    }
    fn scan_all(&self) {
        self.inner.scan_all();
        self.wake.wake();
    }
    fn scan_library(&self, id: Id) {
        self.inner.scan_library(id);
        self.wake.wake();
    }
    fn scan_paths(&self, paths: &[std::path::PathBuf]) {
        self.inner.scan_paths(paths);
        self.wake.wake();
    }
    fn scan_paths_ready(&self, paths: &[std::path::PathBuf]) {
        self.inner.scan_paths_ready(paths);
        self.wake.wake();
    }
    fn restore_pictures(&self) -> bool {
        self.inner.restore_pictures()
    }
    fn watch(&self) -> Box<dyn Any + Send> {
        self.inner.watch()
    }
}

/// What `boot` needs back from the setup.
pub struct MetaSetup {
    pub runtime: MetaRuntime,
    pub identifier: Option<Arc<dyn engine_domain::Identifier>>,
    /// Identify for albums and artists; none while MusicBrainz is switched off.
    pub music_identifier: Option<Arc<dyn engine_domain::music_requests::MusicIdentifier>>,
}

/// TMDB is paused for this long after the API refused the key.
const BAD_KEY_PAUSE_MS: i64 = 3600 * 1000;

/// Starts the worker. `status` receives the admin status line.
pub fn start(
    env: MetaEnv,
    key: Option<Secret>,
    wake: &MetaWake,
    status: impl Fn(String) + Send + Sync + 'static,
    tmdb_problem: impl Fn(Option<swiftly_proto::v1::Problem>) + Send + Sync + 'static,
    tasks: Option<crate::tasks::TaskBoard>,
) -> Option<MetaSetup> {
    let rt = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("metadata")
        .on_thread_start(crate::gate::lower_priority)
        .enable_all()
        .build()
        .map_err(|e| tracing::warn!(error = %e, "metadata worker can not start"))
        .ok()?;
    let paused_until = Arc::new(AtomicI64::new(0));
    let mut online = None;
    let mut tmdb_lang = String::new();
    if let Some(key) = key {
        let clock = Arc::clone(&env.clock);
        let flag = Arc::clone(&paused_until);
        match crate::net::Transport::new() {
            Ok(t) => {
                let t = t.on_key_refused(move || {
                    flag.store(clock() + BAD_KEY_PAUSE_MS, Ordering::SeqCst);
                });
                let (lang, country) =
                    language_from(detect_language(|k| std::env::var(k).ok()).as_deref());
                tracing::info!(language = %lang, country = %country, "TMDB is on");
                tmdb_lang = backfill_marker(&lang, &country);
                let client = TmdbClient::new(t, key, &lang, &country);
                online = Some(Arc::new(MetaJob::new(env.clone(), Some(client))));
            }
            Err(e) => tracing::warn!(error = ?e, "TMDB is off: no HTTP client"),
        }
    }
    // MusicBrainz needs no key; `SWIFTLY_MUSICBRAINZ=off` switches the name look-ups off.
    let mb = if variable(MUSICBRAINZ_ENV) == Some(false) {
        None
    } else {
        crate::net::Transport::new().ok().map(|t| {
            Arc::new(engine_meta::MusicBrainzJob::new(
                env.clone(),
                engine_meta::MusicBrainzClient::new(t).at(Urgency::Background),
            ))
        })
    };
    // Picture and text for the library's artists (Wikimedia, Wikipedia): same on/off switch.
    let profile = if variable(MUSICBRAINZ_ENV) == Some(false) {
        None
    } else {
        crate::net::Transport::new().ok().map(|t| {
            Arc::new(engine_meta::ArtistProfileJob::new(
                env.clone(),
                engine_meta::MusicBrainzClient::new(t.clone()).at(Urgency::Background),
                t,
            ))
        })
    };
    let identifier: Option<Arc<dyn engine_domain::Identifier>> = online.as_ref().map(|job| {
        Arc::new(BlockingIdentifier {
            job: Arc::clone(job),
            handle: rt.handle().clone(),
        }) as Arc<dyn engine_domain::Identifier>
    });
    let music = if variable(MUSICBRAINZ_ENV) == Some(false) {
        None
    } else {
        let covers = env.cache_dir.parent().and_then(music_covers);
        crate::net::Transport::new().ok().map(|t| {
            Arc::new(engine_meta::MusicIdentity::new(
                env.clone(),
                engine_meta::MusicBrainzClient::new(t),
                covers,
            ))
        })
    };
    let music_identifier = music.as_ref().map(|m| {
        Arc::new(engine_meta::BlockingMusicIdentifier {
            inner: Arc::clone(m),
            handle: rt.handle().clone(),
        }) as Arc<dyn engine_domain::music_requests::MusicIdentifier>
    });
    // The artists of the library, ready before somebody opens them. Beside the worker: it waits behind
    // everybody who asks MusicBrainz for something.
    if let Some(warmer) = env
        .cache_dir
        .parent()
        .and_then(|dir| artist_warmer(env.clone(), dir))
    {
        let window = Arc::clone(&wake.2);
        rt.spawn(async move {
            let allowed = move || window.get().is_some_and(|f| f());
            loop {
                tokio::time::sleep(TICK).await;
                match warmer.run_pass(WARM_BUDGET, &allowed).await {
                    Ok(0) => {}
                    Ok(read) => tracing::debug!(read, "artists read from outside"),
                    Err(e) => tracing::debug!(error = %e, "reading artists from outside waits"),
                }
            }
        });
    }
    let ctx = Arc::new(Ctx {
        offline: Arc::new(
            MetaJob::<engine_meta::NoNet>::new(env.clone(), None).with_net_later(online.is_some()),
        ),
        online,
        mb,
        profile,
        music,
        window: Arc::clone(&wake.2),
        env,
        paused_until,
        tmdb_lang,
        wake: Arc::clone(&wake.0),
        scanned: Arc::clone(&wake.4),
        playing: Arc::clone(&wake.1),
        wishes: Arc::clone(&wake.3),
        status: Box::new(status),
        problem: Box::new(tmdb_problem),
        tasks,
    });
    let first = Arc::clone(&ctx);
    rt.spawn(async move {
        while let Err(e) = tokio::spawn(unread_worker(Arc::clone(&first))).await {
            tracing::error!(error = %e, "the NFO reader stopped, restarting");
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    // Supervisor: if the worker loop ever dies, say so and start it again.
    rt.spawn(async move {
        loop {
            let c = Arc::clone(&ctx);
            if let Err(e) = tokio::spawn(worker(c)).await {
                tracing::error!(error = %e, "metadata worker stopped, restarting");
                (ctx.status)(format!("{}, pending: ?", ctx.tmdb_word(true)));
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    });
    Some(MetaSetup {
        runtime: MetaRuntime(Some(rt)),
        identifier,
        music_identifier,
    })
}

struct Ctx {
    env: MetaEnv,
    online: Option<Arc<MetaJob<crate::net::Transport>>>,
    offline: Arc<MetaJob<engine_meta::NoNet>>,
    mb: Option<Arc<engine_meta::MusicBrainzJob<crate::net::Transport>>>,
    profile: Option<Arc<engine_meta::ArtistProfileJob<crate::net::Transport>>>,
    /// Covers of albums an administrator identified.
    music: Option<Arc<engine_meta::MusicIdentity<crate::net::Transport>>>,
    window: WindowSource,
    /// Unix ms until which TMDB is paused (refused key); 0 = not paused.
    paused_until: Arc<AtomicI64>,
    /// `de-DE` style; the backfill runs again when it differs from the one it last ran in.
    tmdb_lang: String,
    wake: Arc<Notify>,
    /// Woken since the files that could not be read were tried last.
    scanned: Arc<AtomicBool>,
    playing: PlayingSource,
    /// Titles without a poster that somebody looks at.
    wishes: Arc<PosterWishes>,
    status: Box<dyn Fn(String) + Send + Sync>,
    problem: Box<dyn Fn(Option<swiftly_proto::v1::Problem>) + Send + Sync>,
    /// The job board the passes are recorded on.
    tasks: Option<crate::tasks::TaskBoard>,
}

impl Ctx {
    /// The language of artist texts: the admin's metadata language (wizard setting), else the
    /// server's detected one; `engine_meta` falls back to English for one it has no Wikipedia for.
    fn profile_language(&self) -> String {
        let chosen = self
            .env
            .settings
            .get("metadata.language")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|v| !v.trim().is_empty());
        let l = chosen
            .or_else(|| detect_language(|k| std::env::var(k).ok()))
            .unwrap_or_default();
        engine_meta::artist_pictures::profile_lang(&l).to_owned()
    }

    fn paused(&self) -> bool {
        (self.env.clock)() < self.paused_until.load(Ordering::SeqCst)
    }

    fn tmdb_word(&self, crashed: bool) -> String {
        let w = if crashed {
            "error"
        } else if self.online.is_none() {
            "off"
        } else if self.paused() {
            "bad_key"
        } else {
            "on"
        };
        format!("tmdb: {w}")
    }

    /// What an admin should see when TMDB does not work: a refused key, or answers that fail.
    fn tmdb_problem(&self, t: &Tally) -> Option<swiftly_proto::v1::Problem> {
        use swiftly_proto::v1::Severity;
        self.online.as_ref()?;
        if self.paused() {
            return Some(crate::checks::problem(
                engine_api_swiftly::TMDB_KEY_REFUSED,
                Severity::Warning,
                "TMDB refused the API key; online titles and pictures are paused for an hour.",
                "Check the key in SWIFTLY_TMDB_KEY or SWIFTLY_TMDB_KEY_FILE.",
            ));
        }
        (t.deferred > 0 && t.online == 0).then(|| {
            crate::checks::problem(
                "metadata_tmdb_unreachable",
                Severity::Warning,
                format!(
                    "TMDB did not answer for {} items (rate limit or network); they are retried later.",
                    t.deferred
                ),
                "Check that this server can reach api.themoviedb.org.",
            )
        })
    }

    fn line(&self, pending: usize) -> String {
        format!("{}, pending: {pending}", self.tmdb_word(false))
    }

    /// Runs one item in its own task, so a panic only costs that item. False when it failed.
    async fn run_item(&self, id: Id) -> Option<engine_meta::Outcome> {
        let result = match (&self.online, self.paused()) {
            (Some(job), false) => {
                let job = Arc::clone(job);
                tokio::spawn(async move { job.run_item(id).await }).await
            }
            _ => {
                // NFO and local images only; the offline job is cheap and has no network.
                let job = Arc::clone(&self.offline);
                tokio::spawn(async move { job.run_item(id).await }).await
            }
        };
        match result {
            Ok(Ok(o)) => Some(o),
            Ok(Err(e)) => {
                tracing::warn!(item = %id, error = %e, "metadata failed for an item");
                None
            }
            Err(e) => {
                tracing::error!(item = %id, error = %e, "metadata task panicked");
                None
            }
        }
    }
}

impl Ctx {
    /// Reads the NFO files of titles nobody looked at yet, with `again` also those that failed.
    /// Until then people with limits do not see them, so this waits for nothing else.
    async fn read_unread(&self, again: bool) {
        let mut left = if again {
            self.env.meta.unread(true, u32::MAX).unwrap_or_default()
        } else {
            Vec::new()
        };
        loop {
            let mut ids = self.env.meta.unread(false, UNREAD).unwrap_or_default();
            if ids.is_empty() {
                ids = left.split_off(left.len().saturating_sub(UNREAD as usize));
            }
            if ids.is_empty() {
                return;
            }
            let job = Arc::clone(&self.offline);
            match tokio::task::spawn_blocking(move || job.read_first(&ids)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "NFO files were not read");
                    return;
                }
                Err(e) => {
                    tracing::error!(error = %e, "reading NFO files panicked");
                    return;
                }
            }
        }
    }

    /// Which titles people with limits do not see because their NFO file or rating can not be read.
    fn show_unread(&self) {
        let (Some(board), Ok((failed, list))) =
            (&self.tasks, self.env.meta.unread_problems(UNREAD_LISTED))
        else {
            return;
        };
        board.set_stats(
            "metadata",
            TaskStats {
                failed,
                failures: list
                    .into_iter()
                    .map(|u| TaskFailure {
                        title: u.title,
                        reason_text: crate::tasks::unread_reason_text(&u.why),
                        reason: u.why,
                    })
                    .collect(),
                counted_ms: (self.env.clock)(),
                ..TaskStats::default()
            },
        );
    }

    /// Films and series without a poster, before everything else: what somebody looks at right now,
    /// then in the order of the start page and the libraries.
    async fn posters(
        &self,
        before: i64,
        seen: &mut HashSet<Id>,
        tally: &mut Tally,
        mut step: impl FnMut(),
    ) {
        let Some(job) = &self.online else { return };
        let mut queue: VecDeque<Id> = VecDeque::new();
        let open = |id: Id| {
            matches!(self.env.items.by_id(id), Ok(Some(r))
                if matches!(r.kind, ItemKind::Movie | ItemKind::Series)
                    && r.metadata_at.is_none_or(|at| at < before))
        };
        let next = || {
            if self.paused() {
                return None;
            }
            while let Some(id) = self.wishes.take() {
                if open(id) && seen.insert(id) {
                    return Some(id);
                }
            }
            if queue.is_empty() {
                let limit = u32::try_from(seen.len()).unwrap_or(0) + POSTERS;
                let all = self.env.meta.without_poster(before, limit);
                queue.extend(all.unwrap_or_default());
            }
            while let Some(id) = queue.pop_front() {
                if seen.insert(id) {
                    return Some(id);
                }
            }
            None
        };
        let done = |o: Option<engine_meta::Outcome>| {
            tally.count(o.as_ref());
            step();
        };
        job.run_posters(next, done).await;
    }

    /// The other pictures of titles that have their poster, [`REST`] titles at once; true while more
    /// are left.
    async fn rest_of_pictures(&self) -> bool {
        let (Some(job), false) = (&self.online, self.paused()) else {
            return false;
        };
        let job = Arc::clone(job);
        match tokio::spawn(async move { job.fetch_rest(REST).await }).await {
            Ok(Ok(more)) => more,
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "fetching pictures failed");
                false
            }
            Err(e) => {
                tracing::error!(error = %e, "the picture task panicked");
                false
            }
        }
    }
}

fn pending(meta: &Arc<dyn MetaRepo>, before: i64, limit: u32) -> Vec<Id> {
    meta.pending_meta(&KINDS, before, limit).unwrap_or_default()
}

async fn unread_worker(c: Arc<Ctx>) {
    let mut tried: Option<std::time::Instant> = None;
    loop {
        let again = c.scanned.swap(false, Ordering::Relaxed)
            || tried.is_none_or(|t| t.elapsed() > UNREAD_AGAIN);
        if again {
            tried = Some(std::time::Instant::now());
        }
        c.read_unread(again).await;
        c.show_unread();
        tokio::time::sleep(UNREAD_TICK).await;
    }
}

async fn worker(c: Arc<Ctx>) {
    (c.status)(c.line(0));
    let mut repick_after = 0i64;
    loop {
        // Once per picture-rule revision: re-pick the TMDB pictures of the library.
        if let (Some(job), false) = (&c.online, c.paused() || (c.env.clock)() < repick_after) {
            let job = Arc::clone(job);
            let (clock, playing) = (Arc::clone(&c.env.clock), Arc::clone(&c.playing));
            let is_playing: Arc<dyn Fn() -> bool + Send + Sync> =
                Arc::new(move || playing.get().is_some_and(|f| f(clock())));
            let run = tokio::spawn(async move {
                job.apply_image_rule(is_playing, REPICK_GAP, REPICK_PLAYING_POLL)
                    .await
            })
            .await;
            match run {
                Ok(Ok(Some(n))) => {
                    tracing::info!(changed = n, "pictures re-picked with the new rule")
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => {
                    repick_after = (c.env.clock)() + BAD_KEY_PAUSE_MS;
                    tracing::warn!(error = %e, "picture re-pick stopped, it runs again in an hour");
                }
                Err(e) => tracing::error!(error = %e, "picture re-pick panicked"),
            }
        }
        // Titles from before the engine knew trailers on the net get them in this pass.
        if c.online.is_some()
            && !c.paused()
            && let Err(e) = engine_meta::trailers::refresh_for_trailers(&c.env)
        {
            tracing::warn!(error = %e, "asking again for trailers failed");
        }
        // The first pass with a TMDB key revisits every item once, including those that were
        // filled offline (frame grab only, no overview), so a key added later fills the gaps.
        // Local files keep priority inside the job; the client's rate limit and the per-item
        // backoff apply as always.
        // The marker holds the language of that pass, so a new language fetches everything again.
        let backfill = c.online.is_some()
            && !c.paused()
            && c.env.settings.get(BACKFILL_KEY).ok().flatten()
                != Some(serde_json::Value::String(c.tmdb_lang.clone()));
        let before = if backfill {
            i64::MAX
        } else {
            (c.env.clock)() - REFRESH_MS
        };
        // One pass: every pending item once. Items that fail are logged and skipped.
        let mut seen: HashSet<Id> = HashSet::new();
        let mut tally = Tally::default();
        // Posters come first only where a title has none yet, a weekly refresh is no reason.
        let posters_before = if backfill { i64::MAX } else { i64::MIN };
        // One recorded run per pass that had work.
        let mut record: Option<crate::tasks::RunGuard> = None;
        loop {
            let open = pending(&c.env.meta, before, 10_000).len() as u64;
            if record.is_none() && open > 0 {
                record = c.tasks.as_ref().and_then(|b| b.begin("metadata"));
            }
            let (mut done, all) = (seen.len() as u64, seen.len() as u64 + open);
            let mut step = || {
                done += 1;
                if let Some(r) = &record {
                    r.progress(done, all.max(done));
                }
            };
            // Posters, then a batch of the rest: backdrops and faces beside seasons and episodes.
            c.posters(posters_before, &mut seen, &mut tally, &mut step)
                .await;
            let rest = c.rest_of_pictures().await;
            let ids = pending(
                &c.env.meta,
                before,
                u32::try_from(seen.len()).unwrap_or(0) + BATCH,
            );
            let fresh: Vec<Id> = ids.into_iter().filter(|i| !seen.contains(i)).collect();
            if fresh.is_empty() && !rest {
                break;
            }
            for id in fresh {
                // Somebody looks at titles without a poster: those first.
                if !c.wishes.is_empty() {
                    c.posters(posters_before, &mut seen, &mut tally, || {})
                        .await;
                }
                if seen.insert(id) {
                    tally.count(c.run_item(id).await.as_ref());
                }
                tokio::task::yield_now().await;
            }
            let left = pending(&c.env.meta, before, 10_000).len();
            (c.status)(c.line(left));
            if let Some(r) = &record {
                let done = seen.len() as u64;
                r.progress(done, done + left as u64);
            }
        }
        if let Some(r) = record.take() {
            r.finish(if tally.failed == 0 {
                Ok(())
            } else {
                Err(format!("{} titles failed", tally.failed))
            });
        }
        // Only a clean pass counts as the backfill; with errors (or a key that went bad meanwhile)
        // it runs again on the next pass, so a TMDB outage never leaves the gaps for good.
        if backfill && tally.failed == 0 && !c.paused() {
            let _ = c.env.settings.set(
                BACKFILL_KEY,
                serde_json::Value::String(c.tmdb_lang.clone()),
                (c.env.clock)(),
            );
        }
        if !seen.is_empty() {
            tracing::info!(
                items = seen.len(),
                tmdb = %c.tmdb_word(false),
                from_tmdb = tally.online,
                local_only = tally.local_only,
                no_match = tally.no_match,
                deferred = tally.deferred,
                failed = tally.failed,
                backfill,
                "metadata pass finished"
            );
        }
        // Pictures that are gone from the cache and portraits of guest stars: only now that every
        // title has its texts, and no longer than until a new title waits.
        while let (Some(job), false) = (&c.online, c.paused()) {
            let job = Arc::clone(job);
            let batch = async move {
                let lost = job.restore_pictures(PORTRAITS).await?;
                Ok::<_, engine_domain::EngineError>(job.fetch_portraits(PORTRAITS).await? || lost)
            };
            match tokio::spawn(batch).await {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => break,
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "fetching pictures failed");
                    break;
                }
                Err(e) => {
                    tracing::error!(error = %e, "the picture task panicked");
                    break;
                }
            }
            let limit = u32::try_from(seen.len()).unwrap_or(0) + 1;
            if pending(&c.env.meta, before, limit)
                .iter()
                .any(|i| !seen.contains(i))
            {
                break;
            }
        }
        // Artist pictures and album covers that are gone from the cache: a few per round, from
        // Wikimedia and the Cover Art Archive (no MusicBrainz request), so not tied to the window.
        if let Some(p) = &c.profile
            && let Err(e) = p.restore_pictures(LOST_MUSIC).await
        {
            tracing::warn!(error = %e, "lost artist pictures can not be listed");
        }
        if let Some(m) = &c.music
            && let Err(e) = m.restore_covers(LOST_MUSIC).await
        {
            tracing::warn!(error = %e, "lost album covers can not be listed");
        }
        // Library albums nobody gave a cover yet.
        if let Some(m) = &c.music {
            match m.fill_covers(NEW_COVERS).await {
                Ok(0) => {}
                Ok(found) => tracing::info!(found, "albums got a cover"),
                Err(e) => tracing::warn!(error = %e, "albums without a cover can not be listed"),
            }
        }
        // Artist and album ids by name: only while the window is open, never while someone plays.
        if let Some(mb) = &c.mb {
            let window = Arc::clone(&c.window);
            let allowed = move || window.get().is_some_and(|f| f());
            if allowed() {
                match mb.run_pass(MB_BUDGET, &allowed).await {
                    Ok(p) if p.requests + p.from_cache > 0 => tracing::info!(
                        requests = p.requests,
                        found = p.found,
                        cached = p.from_cache,
                        stopped = p.stopped,
                        "MusicBrainz pass finished"
                    ),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "MusicBrainz pass failed"),
                }
            }
        }
        // Picture and text of the library's artists: the same window, after the id pass.
        if let Some(p) = &c.profile {
            let window = Arc::clone(&c.window);
            let allowed = move || window.get().is_some_and(|f| f());
            if allowed() {
                let lang = c.profile_language();
                match p.run_pass(PROFILE_BUDGET, &lang, &allowed).await {
                    Ok(r) if r.looked > 0 => tracing::info!(
                        looked = r.looked,
                        pictures = r.pictures,
                        overviews = r.overviews,
                        stopped = r.stopped,
                        "artist profile pass finished"
                    ),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "artist profile pass failed"),
                }
                match p.renew_pictures(RENEW_BUDGET, &allowed).await {
                    Ok(0) => {}
                    Ok(new) => tracing::info!(new, "artists got a newer picture"),
                    Err(e) => {
                        tracing::warn!(error = %e, "looking for newer artist pictures failed")
                    }
                }
            }
        }
        (c.problem)(c.tmdb_problem(&tally));
        (c.status)(c.line(pending(&c.env.meta, before, 10_000).len()));
        tokio::select! {
            () = c.wake.notified() => {}
            () = tokio::time::sleep(TICK) => {}
        }
    }
}

/// What the backfill marker remembers: the language only. A new match-rules version never
/// re-fetches every item; it only lets the remembered "no match" items try again (backoff).
fn backfill_marker(lang: &str, country: &str) -> String {
    format!("{lang}-{country}")
}

/// The text search behind the music request page and the track lists the slskd matcher needs
/// (one MusicBrainz client, one limiter); none while MusicBrainz is switched off.
pub fn music_search(
    cache_dir: &std::path::Path,
) -> Option<(
    Arc<dyn engine_domain::music_requests::MusicCatalog>,
    Arc<dyn engine_domain::music_requests::MusicAlbumInfo>,
)> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    crate::net::Transport::new().ok().map(|t| {
        let m = Arc::new(
            engine_meta::MusicSearch::new(engine_meta::MusicBrainzClient::new(t))
                .with_shelf(cache_dir.join("discographies")),
        );
        (
            Arc::clone(&m) as Arc<dyn engine_domain::music_requests::MusicCatalog>,
            m as Arc<dyn engine_domain::music_requests::MusicAlbumInfo>,
        )
    })
}

/// Finds the songs of an imported playlist; none while MusicBrainz is switched off.
pub fn playlist_songs() -> Option<Arc<dyn engine_domain::playlist_import::SongFinder>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    let client = engine_meta::MusicBrainzClient::new(crate::net::Transport::new().ok()?);
    Some(Arc::new(engine_meta::PlaylistSongs::new(client)))
}

/// Reads the artists of the library into the folders [`music_search`] and [`song_catalog`] look into.
fn artist_warmer(
    env: MetaEnv,
    cache_dir: &std::path::Path,
) -> Option<engine_meta::ArtistWarmer<crate::net::Transport>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    let t = crate::net::Transport::new().ok()?;
    let albums = engine_meta::MusicSearch::new(engine_meta::MusicBrainzClient::new(t.clone()))
        .with_shelf(cache_dir.join("discographies"));
    let songs = engine_meta::Songs::new(t, cache_dir.join("songs"));
    Some(engine_meta::ArtistWarmer::new(env, albums, songs))
}

/// The "Neu erschienen" source (new albums of the library's artists); none while MusicBrainz is
/// switched off. It shares the one MusicBrainz request limiter with the request search.
pub fn new_release_catalog() -> Option<Arc<dyn engine_domain::music_requests::NewReleaseCatalog>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    crate::net::Transport::new().ok().map(|t| {
        Arc::new(engine_meta::NewReleases::new(
            engine_meta::MusicBrainzClient::new(t),
        )) as Arc<dyn engine_domain::music_requests::NewReleaseCatalog>
    })
}

/// The "Beliebte Künstler" source (ListenBrainz sitewide top artists, no key); none while the
/// music catalogs are switched off with `SWIFTLY_MUSICBRAINZ=off`.
pub fn top_artist_catalog() -> Option<Arc<dyn engine_domain::music_requests::TopArtistCatalog>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    crate::net::Transport::new().ok().map(|t| {
        Arc::new(engine_meta::TopArtists::new(t))
            as Arc<dyn engine_domain::music_requests::TopArtistCatalog>
    })
}

/// The cover proxy for the music pages (covers of new releases and of the request search). It
/// keeps its files in `<cache>/covers`; none while MusicBrainz is switched off.
pub fn music_covers(
    cache_dir: &std::path::Path,
) -> Option<Arc<dyn engine_domain::music_requests::CoverSource>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    crate::net::Transport::new().ok().map(|t| {
        Arc::new(engine_meta::MusicCovers::new(t, cache_dir.join("covers")))
            as Arc<dyn engine_domain::music_requests::CoverSource>
    })
}

/// Pictures of chart artists the library does not hold (MusicBrainz links, Wikidata, Wikimedia
/// Commons). Kept in `<cache>/artists`; none while MusicBrainz is switched off.
pub fn artist_pictures(
    cache_dir: &std::path::Path,
) -> Option<Arc<dyn engine_domain::music_requests::ArtistPictureSource>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    crate::net::Transport::new().ok().map(|t| {
        Arc::new(engine_meta::ArtistPictures::new(
            t,
            cache_dir.join("artists"),
        )) as Arc<dyn engine_domain::music_requests::ArtistPictureSource>
    })
}

/// Wide pictures of artists from the Lidarr the admin connected, kept in `<cache>/wide`.
pub fn wide_pictures(
    music: engine_requests::MusicRequests,
    cache_dir: &std::path::Path,
) -> Arc<dyn engine_domain::music_requests::ArtistWideSource> {
    Arc::new(engine_meta::WidePictures::new(
        music,
        cache_dir.join("wide"),
    ))
}

/// `on`: ask the Labs address of ListenBrainz who is similar. It names no terms, so it is off by itself.
const SIMILAR_ENV: &str = "SWIFTLY_SIMILAR_ARTISTS";

/// Charts, popular songs, songs nobody here has, similar artists (ListenBrainz and MusicBrainz, no
/// key). Kept in `<cache>/songs`; none while MusicBrainz is switched off.
pub fn song_catalog(
    cache_dir: &std::path::Path,
) -> Option<Arc<dyn engine_domain::music_requests::SongCatalog>> {
    if variable(MUSICBRAINZ_ENV) == Some(false) {
        return None;
    }
    crate::net::Transport::new().ok().map(|t| {
        let similar = variable(SIMILAR_ENV) == Some(true);
        Arc::new(engine_meta::Songs::new(t, cache_dir.join("songs")).with_similar(similar))
            as Arc<dyn engine_domain::music_requests::SongCatalog>
    })
}

#[cfg(test)]
mod language_tests {
    use super::language_from;

    #[test]
    fn backfill_marker_is_the_language_alone() {
        assert_eq!(super::backfill_marker("de", "DE"), "de-DE");
    }

    #[test]
    fn language_setting_parses_and_falls_back() {
        let l = |v| language_from(v);
        assert_eq!(l(Some("de-DE")), ("de".into(), "DE".into()));
        assert_eq!(l(Some("pt_br")), ("pt".into(), "BR".into()));
        assert_eq!(l(Some("de")), ("de".into(), "DE".into()));
        assert_eq!(l(None), ("en".into(), "US".into()));
        assert_eq!(l(Some("german; drop")), ("en".into(), "US".into()));
    }

    fn detect(pairs: &[(&str, &str)]) -> (String, String) {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let d =
            super::detect_language(|k| owned.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()));
        language_from(d.as_deref())
    }

    #[test]
    fn language_follows_override_then_zone_then_locale() {
        let de = || ("de".to_owned(), "DE".to_owned());
        assert_eq!(detect(&[("TZ", "Europe/Berlin")]), de());
        assert_eq!(detect(&[("LANG", "de_DE.UTF-8")]), de());
        assert_eq!(
            detect(&[
                ("SWIFTLY_METADATA_LANGUAGE", "fr-FR"),
                ("TZ", "Europe/Berlin")
            ]),
            ("fr".into(), "FR".into())
        );
        // The zone wins over a generic locale; unknown zones and C locales fall through.
        assert_eq!(
            detect(&[("TZ", "Europe/Berlin"), ("LANG", "en_US.UTF-8")]),
            de()
        );
        assert_eq!(
            detect(&[("TZ", "America/New_York"), ("LANG", "C.UTF-8")]),
            ("en".into(), "US".into())
        );
        assert_eq!(
            detect(&[("TZ", "UTC"), ("LANG", "pt_BR.UTF-8")]),
            ("pt".into(), "BR".into())
        );
        assert_eq!(detect(&[]), ("en".into(), "US".into()));
    }
}

#[cfg(test)]
mod key_order_tests {
    use super::*;

    fn secret(v: &str) -> Option<Secret> {
        Some(Secret::new(v.to_owned()))
    }

    // These tests compare keys but never format one: a failing check names the case only.
    fn picked(r: Option<(Secret, KeySource)>) -> Option<(String, KeySource)> {
        r.map(|(k, s)| (k.expose().to_owned(), s))
    }

    #[test]
    fn own_key_wins_over_saved_over_built_in_over_none() {
        let own = picked(pick_key(
            secret("own"),
            || secret("saved"),
            secret("builtin"),
        ));
        assert!(own == Some(("own".to_owned(), KeySource::Own)), "own first");
        let saved = picked(pick_key(None, || secret("saved"), secret("builtin")));
        assert!(
            saved == Some(("saved".to_owned(), KeySource::Own)),
            "saved second"
        );
        let built = picked(pick_key(None, || None, secret("builtin")));
        assert!(
            built == Some(("builtin".to_owned(), KeySource::BuiltIn)),
            "built-in third"
        );
        assert!(picked(pick_key(None, || None, None)).is_none(), "none last");
    }

    #[test]
    fn the_built_in_key_is_next_only_without_a_key_from_the_environment() {
        let (own, builtin) = (secret("own"), secret("builtin"));
        assert!(builtin_is_next(None, builtin.as_ref()));
        assert!(!builtin_is_next(own.as_ref(), builtin.as_ref()));
        assert!(!builtin_is_next(None, None));
    }

    #[test]
    fn the_saved_key_is_not_even_read_when_an_own_key_exists() {
        let r = pick_key(secret("own"), || panic!("read the saved key"), None);
        assert!(r.is_some());
    }

    #[test]
    fn an_empty_or_blank_built_in_key_counts_as_none() {
        assert!(builtin_from(None).is_none());
        assert!(builtin_from(Some("")).is_none());
        assert!(builtin_from(Some("  \n")).is_none());
        assert!(builtin_from(Some(" abc\n")).is_some_and(|k| k.expose() == "abc"));
    }

    #[test]
    fn the_build_time_variable_is_what_gets_compiled_in() {
        // Run with the variable set (as the release build does) the key is compiled in; without
        // it there is none. The test sees the same environment the compiler saw.
        let now = std::env::var("SWIFTLY_TMDB_BUILTIN_KEY").ok();
        let want = builtin_from(now.as_deref());
        let have = builtin_from(BUILTIN_KEY);
        assert!(want.is_some() == have.is_some(), "built-in key presence");
        assert!(want == have, "built-in key value");
    }

    #[test]
    fn a_secret_never_prints_its_value() {
        let k = Secret::new("eyJsecretvalue".to_owned());
        assert!(!format!("{k:?}").contains("secretvalue"));
    }

    /// The scanner behind it knows whether the disk of a library is there.
    #[test]
    fn the_waking_scanner_passes_on_that_a_disk_is_away() {
        struct Away;
        impl LibraryScanner for Away {
            fn reachable(&self, _: &std::path::Path) -> bool {
                false
            }
            fn scan_all(&self) {}
            fn scan_library(&self, _: Id) {}
            fn watch(&self) -> Box<dyn Any + Send> {
                Box::new(())
            }
        }
        let s = WakingScanner {
            inner: Arc::new(Away),
            wake: MetaWake::default(),
        };
        assert!(!s.reachable(std::path::Path::new("/music")));
    }
}
