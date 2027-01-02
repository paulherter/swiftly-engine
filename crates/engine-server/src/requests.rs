//! Wiring of media requests (M7): the master key for stored Arr keys, the TMDB discover source
//! and the background loop that keeps requests in step with the library.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use engine_db::Store;
use engine_domain::requests::{DiscoverCard, RequestKind, TitleDetail};
use engine_domain::{Event, EventSink, SettingRepo};
use engine_meta::TmdbClient;
use engine_requests::discover::{DFut, DiscoverSource, PictureSize};
use engine_requests::{HttpConnector, Requests, RequestsConfig, crypto::Seal};
use swiftly_net::HttpTransport;

use crate::net::Transport;

/// `/config/keys/master.key`: 32 random bytes from the OS, created on first use, readable by the
/// owner only. The file appears atomically (temp file, fsync, hard link), so a crash never leaves
/// a short key behind. A file of the wrong size, owner or mode, or a symlink, is a hard error: a
/// silent fresh key would make every saved Arr key unreadable.
pub fn load_master_key(dir: &Path) -> Result<Vec<u8>, String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let keys = dir.join("keys");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&keys)
        .map_err(|e| format!("can not create {}: {e}", keys.display()))?;
    // A directory made by an older start may be looser.
    std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("can not restrict {}: {e}", keys.display()))?;
    let path = keys.join("master.key");
    match read_master_key(&path) {
        Err(KeyRead::Missing) => {}
        Err(KeyRead::Bad(m)) => return Err(m),
        Ok(k) => return Ok(k),
    }
    create_master_key(&keys, &path)?;
    match read_master_key(&path) {
        Ok(k) => Ok(k),
        Err(KeyRead::Missing) => Err(format!("{} vanished while it was created", path.display())),
        Err(KeyRead::Bad(m)) => Err(m),
    }
}

enum KeyRead {
    Missing,
    Bad(String),
}

fn read_master_key(path: &Path) -> Result<Vec<u8>, KeyRead> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let bad = |m: &str| KeyRead::Bad(format!("{} {m}", path.display()));
    let mut f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(KeyRead::Missing),
        Err(e) => {
            return Err(KeyRead::Bad(format!(
                "{} can not be opened: {e}",
                path.display()
            )));
        }
    };
    let md = f
        .metadata()
        .map_err(|e| bad(&format!("can not be read: {e}")))?;
    if !md.is_file() {
        return Err(bad("is not a regular file"));
    }
    if md.uid() != rustix::process::geteuid().as_raw() {
        return Err(bad("belongs to another user"));
    }
    if md.mode() & 0o077 != 0 {
        return Err(bad("is readable by others, run chmod 600 on it"));
    }
    if md.len() != 32 {
        return Err(bad(
            "has the wrong size (it must be 32 bytes); restore it from a backup",
        ));
    }
    let mut key = zeroize::Zeroizing::new(vec![0u8; 32]);
    f.read_exact(&mut key)
        .map_err(|e| bad(&format!("can not be read: {e}")))?;
    Ok(std::mem::take(&mut *key))
}

/// The key that lies there; none is made.
pub(crate) fn stored_master_key(dir: &Path) -> Option<zeroize::Zeroizing<Vec<u8>>> {
    read_master_key(&dir.join("keys/master.key"))
        .ok()
        .map(zeroize::Zeroizing::new)
}

/// Puts another key in place (atomic). The one of now stays as `master.key.before-<stamp>`: a
/// database that was replaced may need it again.
pub(crate) fn replace_master_key(dir: &Path, key: &[u8], stamp: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let keys = dir.join("keys");
    let path = keys.join("master.key");
    let tmp = keys.join(".master.key.new");
    (|| {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&keys)?;
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(key)?;
        f.sync_all()?;
        match std::fs::hard_link(&path, keys.join(format!("master.key.before-{stamp}"))) {
            Err(e)
                if !matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists
                ) =>
            {
                return Err(e);
            }
            _ => {}
        }
        std::fs::rename(&tmp, &path)?;
        std::fs::File::open(&keys)?.sync_all()
    })()
    .map_err(|e: std::io::Error| {
        let _ = std::fs::remove_file(&tmp);
        format!("master.key can not be stored: {e}")
    })
}

fn create_master_key(keys: &Path, path: &Path) -> Result<(), String> {
    use rand::TryRngCore;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng
        .try_fill_bytes(&mut *key)
        .map_err(|e| format!("no random numbers from the system: {e}"))?;
    let tmp = keys.join(format!(".master.key.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let written = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&*key)?;
        f.sync_all()?;
        // Fails when another start was faster: its key stays.
        match std::fs::hard_link(&tmp, path) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
            _ => Ok(()),
        }
    })();
    let _ = std::fs::remove_file(&tmp);
    written.map_err(|e| format!("master.key can not be stored: {e}"))?;
    std::fs::File::open(keys)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("master.key can not be synced: {e}"))
}

struct Tmdb<T> {
    client: TmdbClient<T>,
    settings: Arc<dyn SettingRepo>,
}

impl<T: HttpTransport> Tmdb<T> {
    /// The server's language and country as somebody chose them (wizard, settings, import). Without
    /// a choice the client keeps what it was started with (`MetaJob::library_lang` does the same).
    fn chosen(&self) -> (Option<String>, Option<String>) {
        let setting = |key: &str| {
            let v = self.settings.get(key).ok().flatten()?;
            v.as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
        };
        let language = setting("metadata.language");
        let country = language.as_ref().and_then(|_| setting("metadata.country"));
        (language, country)
    }

    /// Runs one call in the language of the server.
    async fn told<R>(
        &self,
        call: impl Future<Output = Result<R, engine_meta::TmdbError>>,
    ) -> Result<R, String> {
        let (language, country) = self.chosen();
        map(engine_meta::tmdb::with_library_lang(language, country, call).await)
    }
}

/// `de`, `de-DE`, `pt_BR`: two letters, and optionally a country.
fn valid_language(l: &str) -> bool {
    let ok = |s: &str| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic());
    let parts: Vec<&str> = l.split(['-', '_']).collect();
    matches!(parts.as_slice(), [a] | [a, _] if ok(a)) && parts.get(1).is_none_or(|c| ok(c))
}

/// The country of a language that is at home in one. Languages of several (English, Spanish, French,
/// German, Portuguese, Dutch, Arabic, Chinese ...) are not guessed.
fn home_of(language: &str) -> Option<&'static str> {
    Some(match language.to_ascii_lowercase().as_str() {
        "bg" => "BG",
        "cs" => "CZ",
        "da" => "DK",
        "el" => "GR",
        "et" => "EE",
        "fi" => "FI",
        "he" => "IL",
        "hr" => "HR",
        "hu" => "HU",
        "id" => "ID",
        "is" => "IS",
        "it" => "IT",
        "ja" => "JP",
        "ko" => "KR",
        "lt" => "LT",
        "lv" => "LV",
        "nb" | "nn" | "no" => "NO",
        "pl" => "PL",
        "ro" => "RO",
        "sk" => "SK",
        "sl" => "SI",
        "sv" => "SE",
        "th" => "TH",
        "tr" => "TR",
        "uk" => "UA",
        "vi" => "VN",
        _ => return None,
    })
}

/// The country of the streaming services: the chosen one, else the one in the chosen language
/// (`de-AT`), else the home of that language, else the one the server started with. Only two letters are a country.
fn region_of(language: Option<&str>, country: Option<String>, own: &str) -> String {
    let named = language.and_then(|l| l.split(['-', '_']).nth(1).map(str::to_owned));
    let home = language.and_then(|l| home_of(l.trim())).map(str::to_owned);
    [country, named, home, Some(own.to_owned())]
        .into_iter()
        .flatten()
        .map(|c| c.to_ascii_uppercase())
        .find(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()))
        .unwrap_or_default()
}

fn map<T>(r: Result<T, engine_meta::TmdbError>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

impl<T: HttpTransport + 'static> DiscoverSource for Tmdb<T> {
    fn language(&self) -> String {
        let (language, country) = self.chosen();
        [language, country]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("-")
    }
    fn region(&self) -> String {
        let (language, country) = self.chosen();
        region_of(language.as_deref(), country, self.client.country())
    }
    fn search(&self, query: &str, page: u32) -> DFut<'_, Vec<DiscoverCard>> {
        let q = query.to_owned();
        Box::pin(async move { self.told(self.client.discover_search(&q, page)).await })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async move { self.told(self.client.discover_trending()).await })
    }
    fn popular(&self, kind: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async move { self.told(self.client.discover_popular(kind)).await })
    }
    fn upcoming(&self, kind: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async move { self.told(self.client.discover_upcoming(kind)).await })
    }
    fn poster(&self, path: &str) -> DFut<'_, Vec<u8>> {
        self.picture(path, PictureSize::Poster)
    }
    fn picture(&self, path: &str, size: PictureSize) -> DFut<'_, Vec<u8>> {
        let path = path.to_owned();
        let size = match size {
            PictureSize::Poster => "w342",
            PictureSize::Wide => "w1280",
            PictureSize::Person => "w185",
            PictureSize::Still => "w300",
            PictureSize::Logo => "w92",
        };
        Box::pin(async move { map(self.client.download_image(size, &path).await) })
    }
    fn raw(&self, path: &str, query: &[(String, String)]) -> DFut<'_, serde_json::Value> {
        let path = path.to_owned();
        let query = query.to_vec();
        Box::pin(async move {
            // Seerr clients name the language of the person asking (`language=de`): this one call uses it.
            let lang = query
                .iter()
                .find(|(k, v)| k == "language" && valid_language(v))
                .map(|(_, v)| v.replace('_', "-"));
            let pairs: Vec<(&str, &str)> = query
                .iter()
                .filter(|(k, _)| k != "language")
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let call = async {
                if path == "search/multi"
                    && let Some((_, q)) = pairs.iter().find(|(k, _)| *k == "query")
                {
                    let page = pairs
                        .iter()
                        .find(|(k, _)| *k == "page")
                        .and_then(|(_, p)| p.parse().ok())
                        .unwrap_or(1);
                    return self.client.search_ranked(q, page).await;
                }
                self.client.raw_json(&path, &pairs).await
            };
            match lang {
                Some(l) => map(engine_meta::tmdb::with_library_lang(Some(l), None, call).await),
                None => self.told(call).await,
            }
        })
    }
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move { self.told(self.client.discover_detail(kind, id)).await })
    }
}

pub fn build(
    store: &Store,
    sink: Arc<dyn EventSink>,
    master: &[u8],
    tmdb_key: Option<swiftly_net::redact::Secret>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Requests {
    let transport = tmdb_key.is_some().then(|| Transport::new().ok()).flatten();
    build_over(store, sink, master, tmdb_key.zip(transport), clock)
}

/// Lab only (`lab-delete`): this engine deletes titles. The word in the log is what the image build looks for in the binary.
#[cfg(feature = "lab-delete")]
fn lab_delete(requests: Requests) -> Requests {
    const _: () = assert!(
        option_env!("SWIFTLY_UPDATE_PUBKEY").is_none()
            && option_env!("SWIFTLY_REPO_OWNER").is_none()
            && option_env!("SWIFTLY_TMDB_BUILTIN_KEY").is_none(),
        "lab-delete never goes into a release"
    );
    tracing::warn!("swiftly-lab-delete: an engine of the lab, it deletes the files of titles");
    requests
        .with_released(engine_requests::Released {
            delete_title: true,
            ..engine_requests::RELEASED
        })
        .with_own_way(true)
}

/// [`build`] with the way to TMDB given: tests answer for it.
fn build_over<T: HttpTransport + 'static>(
    store: &Store,
    sink: Arc<dyn EventSink>,
    master: &[u8],
    tmdb: Option<(swiftly_net::redact::Secret, T)>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Requests {
    let discover = tmdb.map(|(key, transport)| {
        // The language as long as nobody chose one in the settings.
        let (lang, country) = crate::meta::language_from(
            crate::meta::detect_language(|k| std::env::var(k).ok()).as_deref(),
        );
        Arc::new(Tmdb {
            client: TmdbClient::new(transport, key, &lang, &country),
            settings: Arc::new(store.clone()),
        }) as Arc<dyn DiscoverSource>
    });
    let requests = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink,
        clock,
        seal: Seal::new(master),
        connector: Arc::new(HttpConnector),
        discover,
    })
    .with_issues(Arc::new(store.clone()))
    .with_delete_asks(Arc::new(store.clone()))
    .with_blocklist(Arc::new(store.clone()))
    .with_watchlist(Arc::new(store.clone()))
    .with_ratings(Arc::new(store.clone()))
    .with_cleanup(Arc::new(store.clone()));
    #[cfg(feature = "lab-delete")]
    let requests = lab_delete(requests);
    requests
}

/// The music request area (its own table, rights and quota; off while no music library has music on). `albums` brings Soulseek
/// and Usenet along (the music switch); Lidarr is always there.
pub fn build_music(
    store: &Store,
    sink: Arc<dyn engine_domain::EventSink>,
    master: &[u8],
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    albums: Option<Arc<dyn engine_domain::music_requests::MusicAlbumInfo>>,
    ingest: Arc<dyn engine_requests::ImportTrigger>,
) -> engine_requests::MusicRequests {
    let music = engine_requests::MusicRequests::new(engine_requests::MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock,
    })
    .with_sink(sink)
    .with_availability(Arc::new(store.clone()))
    .with_lidarr(
        Arc::new(engine_requests::HttpLidarrConnector),
        Seal::new(master),
        Arc::new(store.clone()),
    );
    // slskd needs the MusicBrainz track list; without it (switched off) the admin routes stay off.
    match albums {
        Some(albums) => music
            .with_slskd(
                Arc::new(engine_requests::HttpSlskdConnector),
                Seal::new(master),
                Arc::new(store.clone()),
                Arc::clone(&albums),
                Arc::clone(&ingest),
            )
            .with_usenet(
                Arc::new(engine_requests::HttpProwlarrConnector),
                Arc::new(engine_requests::HttpSabConnector),
                Seal::new(master),
                Arc::new(store.clone()),
                albums,
                ingest,
            ),
        None => music,
    }
}

/// Puts the songs of imported playlists in their place once they are in the library, and asks for those somebody wants, one
/// after the other. Both stand still while nobody imported anything.
pub fn spawn_playlist_loop(
    lists: engine_requests::playlist_import::PlaylistImports,
    core: engine_core::Core,
) {
    use engine_requests::playlist_import::Step;
    /// A scan reports many changes: they are looked at together.
    const LOOK: Duration = Duration::from_secs(15);
    crate::isolate::forever("playlist songs", move || {
        let (lists, core, mut rx) = (lists.clone(), core.clone(), core.hub().subscribe());
        async move {
            // After a start: something may have come while nobody looked.
            let mut look = Some(tokio::time::Instant::now() + Duration::from_secs(5));
            let mut ask = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                let see = {
                    let core = core.clone();
                    move |user, ids: &[engine_domain::Id]| core.tracks_seen_by(user, ids)
                };
                tokio::select! {
                    ev = rx.recv() => match ev {
                        Ok(Event::LibraryChanged { .. })
                        | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            look.get_or_insert(tokio::time::Instant::now() + LOOK);
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    },
                    () = tokio::time::sleep_until(look.unwrap_or(ask)), if look.is_some() => {
                        look = None;
                        let l = lists.clone();
                        match tokio::task::spawn_blocking(move || l.take_in(&see)).await {
                            Ok(Ok(n)) if n > 0 => tracing::info!(songs = n, "songs took their place in imported playlists"),
                            Ok(Err(e)) => tracing::warn!(error = %e, "imported playlists could not be looked through"),
                            _ => {}
                        }
                        if let Err(e) = lists.let_go().await {
                            tracing::warn!(error = %e, "requests of a playlist could not be taken back");
                        }
                    }
                    () = lists.woken() => ask = tokio::time::Instant::now(),
                    () = tokio::time::sleep_until(ask) => {
                        let rest = match lists.step(&see).await {
                            // MusicBrainz sets the pace; this only keeps a stock of known numbers from running through at once.
                            Ok(Step::Did) => Duration::from_secs(1),
                            Ok(Step::Wait(d)) => d,
                            Ok(Step::Idle) => Duration::from_secs(600),
                            Err(e) => {
                                tracing::warn!(error = %e, "the songs of a playlist could not be asked for");
                                Duration::from_secs(60)
                            }
                        };
                        ask = tokio::time::Instant::now() + rest;
                    }
                }
            }
        }
    });
}

/// Every 30 s approved music requests are sent to Lidarr and sent ones are checked against the
/// library; a library change checks them at once (at most once per 10 s). A new or changed music
/// request that waits for a search starts a round within a moment (rounds at least 5 s apart,
/// which also spaces the Soulseek searches), so a fresh wish does not wait for the tick.
/// `always` false (no music switch): while no Lidarr is connected and on, nothing is touched.
pub fn spawn_music_loop(
    music: engine_requests::MusicRequests,
    hub: &engine_hub::Hub,
    always: bool,
) {
    const SPACING: Duration = Duration::from_secs(5);
    let hub = hub.clone();
    crate::isolate::forever("music requests", move || {
        let (music, mut rx) = (music.clone(), hub.subscribe());
        async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            let mut last: Option<tokio::time::Instant> = None;
            let mut pending = false;
            loop {
                let due = last.map_or_else(tokio::time::Instant::now, |t| t + SPACING);
                tokio::select! {
                    ev = rx.recv() => match ev {
                        Ok(Event::LibraryChanged { .. })
                            if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) => {}
                        Ok(Event::MusicRequestChanged { .. }) => {
                            // Rounds change requests too: only a request that waits for
                            // work asks for another round.
                            pending = music.wants_round();
                            if !pending { continue; }
                            if last.is_some_and(|t| t.elapsed() < SPACING) { continue; }
                        }
                        Ok(_) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    },
                    () = tokio::time::sleep_until(due), if pending => {}
                    _ = tick.tick() => {}
                }
                pending = false;
                last = Some(tokio::time::Instant::now());
                if !always && !music.there() {
                    continue;
                }
                if let Err(e) = music.backends_run().await {
                    tracing::warn!(error = %e, "music requests: sending or syncing failed");
                }
            }
        }
    });
}

/// Asks once a day for what is missing of the chart an administrator picked.
pub fn spawn_chart_loop(
    music: engine_requests::MusicRequests,
    source: Arc<dyn engine_domain::music_requests::SongCatalog>,
) {
    crate::isolate::forever("music charts", move || {
        let (music, source) = (music.clone(), Arc::clone(&source));
        async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.tick().await;
            loop {
                tick.tick().await;
                match music.charts_run(&*source).await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(songs = n, "music charts: asked for what is missing"),
                    Err(e) => tracing::warn!(error = %e, "music charts: could not ask"),
                }
            }
        }
    });
}

/// Swiftly Wish holds the requests: they are on, and no Seerr has taken over. Else its rule must not delete by requests nobody looks
/// after any more.
fn wish_is_on(core: &engine_core::Core, seerr: &engine_api_seerr::SeerrLink) -> bool {
    core.requests_switch_on() && seerr.get().is_none()
}

/// Between two looks at the percent while somebody watches a download.
const LIVE_EVERY: Duration = Duration::from_secs(5);

/// After a library change the open requests are checked against the library (at most once per
/// 10 s, however many events arrive); every 30 s they are checked again, approved ones are sent and,
/// while something downloads, the queue is read for progress. While a download runs and somebody looks at
/// requests, the queue alone is read every [`LIVE_EVERY`]. Per-service backoff lives in `Requests`.
pub fn spawn_loop(req: Requests, core: engine_core::Core, seerr: engine_api_seerr::SeerrLink) {
    let hub = core.hub().clone();
    crate::isolate::forever("requests", move || {
        let (req, mut rx) = (req.clone(), hub.subscribe());
        let (core, seerr) = (core.clone(), seerr.clone());
        async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            let mut last_eval: Option<tokio::time::Instant> = None;
            let mut dirty = false;
            let mut debounce = tokio::time::interval(Duration::from_secs(10));
            let mut live = tokio::time::interval(LIVE_EVERY);
            // A slow service is asked again after a pause, never twice in a row.
            live.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let kept = req.clone();
            let _ = tokio::task::spawn_blocking(move || kept.learn_kept_titles()).await;
            loop {
                let mut timed = false;
                tokio::select! {
                    ev = rx.recv() => match ev {
                        Ok(Event::LibraryChanged { .. }) => dirty = true,
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => dirty = true,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    },
                    _ = debounce.tick() => {}
                    _ = tick.tick() => timed = true,
                    _ = live.tick() => {
                        if req.loading() && req.watched() {
                            match req.poll_progress().await {
                                // It left the queue: imported, failed or removed.
                                Ok(true) => {
                                    let _ = req.poll_queue().await;
                                    dirty = true;
                                }
                                Ok(false) => {}
                                Err(e) => tracing::warn!(error = %e, "reading the progress failed"),
                            }
                        }
                        continue;
                    }
                }
                let r = req.clone();
                let due = last_eval.is_none_or(|t| t.elapsed() >= Duration::from_secs(10));
                // `moved`: requests from Seerr whose number in Radarr or Sonarr is still to be looked up.
                let (downloading, moved) = if timed {
                    let r3 = r.clone();
                    tokio::task::spawn_blocking(move || {
                        (
                            r3.has_downloads().unwrap_or(false),
                            r3.misses_numbers().unwrap_or(false),
                        )
                    })
                    .await
                    .unwrap_or_default()
                } else {
                    (false, false)
                };
                if downloading {
                    // The scanner polls faster on a share while a file is expected.
                    crate::hooks::expect_for(90_000);
                }
                // Every round, not only after a change of the library: which film a new file is may be known only a moment later,
                // and that step sends no event.
                if (dirty && due) || timed {
                    dirty = false;
                    last_eval = Some(tokio::time::Instant::now());
                    let r2 = r.clone();
                    let _ = tokio::task::spawn_blocking(move || r2.evaluate_open()).await;
                }
                if timed {
                    if let Err(e) = r.dispatch_approved().await {
                        tracing::warn!(error = %e, "sending requests failed");
                    }
                    if downloading || moved {
                        let _ = r.poll_queue().await;
                    }
                    // The optional "delete after watching" rule, at most once a day.
                    let on = {
                        let (core, seerr) = (core.clone(), seerr.clone());
                        tokio::task::spawn_blocking(move || wish_is_on(&core, &seerr)).await
                    };
                    if !on.unwrap_or(false) {
                        continue;
                    }
                    match r.cleanup_tick().await {
                        Ok(Some(run)) if run.deleted + run.failed > 0 => {
                            tracing::info!(
                                deleted = run.deleted,
                                failed = run.failed,
                                "request cleanup ran"
                            );
                        }
                        Ok(_) => {}
                        Err(e) => tracing::warn!(error = %e, "request cleanup failed"),
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use swiftly_net::{HttpRequest, HttpResponse, MockTransport};

    #[derive(Clone)]
    struct Shared(Arc<MockTransport>);
    impl HttpTransport for Shared {
        async fn send(&self, r: HttpRequest) -> Result<HttpResponse, swiftly_net::ErrorKind> {
            self.0.send(r).await
        }
    }

    /// The `language` of every call to TMDB, in order.
    fn languages(m: &MockTransport) -> Vec<String> {
        m.requests()
            .iter()
            .map(|r| {
                r.url
                    .query_pairs()
                    .find(|(k, _)| k == "language")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default()
            })
            .collect()
    }

    #[test]
    fn the_streaming_services_are_those_of_the_chosen_country() {
        let at = |l: Option<&str>, c: Option<&str>| region_of(l, c.map(str::to_owned), "US");
        assert_eq!(at(Some("de"), Some("at")), "AT");
        assert_eq!(at(Some("de-CH"), None), "CH");
        assert_eq!(at(Some("de"), None), "US");
        assert_eq!(at(None, None), "US");
        assert_eq!(
            at(None, Some("Germany")),
            "US",
            "only two letters are a country"
        );
        assert_eq!(region_of(None, None, ""), "");
    }

    #[test]
    fn a_language_of_one_country_names_it_and_the_others_are_not_guessed() {
        let at = |l: &str| region_of(Some(l), None, "US");
        for (l, c) in [
            ("pl", "PL"),
            ("DA", "DK"),
            ("cs", "CZ"),
            ("ja", "JP"),
            ("el", "GR"),
        ] {
            assert_eq!(at(l), c, "{l}");
        }
        for l in ["en", "es", "pt", "fr", "de", "nl", "zh", "ar", "xx"] {
            assert_eq!(at(l), "US", "{l}");
        }
        // What somebody chose counts before.
        assert_eq!(region_of(Some("pl"), Some("GB".into()), "US"), "GB");
        assert_eq!(at("pl-GB"), "GB");
    }

    #[tokio::test]
    async fn titles_to_request_come_in_the_language_of_the_server() {
        let d = tempfile::tempdir().unwrap();
        let store =
            Store::open(&d.path().join("engine.db"), engine_db::DbOptions::default()).unwrap();
        let mock = Arc::new(MockTransport::new());
        let tmdb = Tmdb {
            client: TmdbClient::new(
                Shared(Arc::clone(&mock)),
                swiftly_net::redact::Secret::new("eyJsecret.key.123"),
                "de",
                "DE",
            ),
            settings: Arc::new(store.clone()),
        };
        // Nobody chose a language: what the server was started with stays.
        let _ = tmdb.trending().await;
        let started_with = languages(&mock);
        assert!(started_with.iter().all(|l| l.starts_with("de")));
        assert_eq!(tmdb.language(), "");

        SettingRepo::set(&store, "metadata.language", "en".into(), 1).unwrap();
        SettingRepo::set(&store, "metadata.country", "US".into(), 1).unwrap();
        assert_eq!(tmdb.language(), "en-US");
        let _ = tmdb.trending().await;
        let _ = tmdb.popular(RequestKind::Movie).await;
        let _ = tmdb.upcoming(RequestKind::Tv).await;
        let _ = tmdb.detail(RequestKind::Movie, 771).await;
        let _ = tmdb.raw("trending/all/week", &[]).await;
        let after = languages(&mock).split_off(started_with.len());
        assert!(after.len() >= 5);
        assert!(after.iter().all(|l| l == "en-US"), "{after:?}");

        // An app that names the language of the person asking gets that one.
        let asked = [("language".to_owned(), "fr".to_owned())];
        let _ = tmdb.raw("trending/all/week", &asked).await;
        assert_eq!(languages(&mock).last().unwrap(), "fr");
    }

    struct NoSink;
    impl EventSink for NoSink {
        fn emit(&self, _: Event) {}
    }

    /// The normal case of a release: no key in the environment, none saved, only the built-in one.
    #[tokio::test]
    async fn search_discover_and_a_request_work_with_only_the_built_in_key() {
        use engine_requests::{Actor, ArrInput, NewRequest};
        let d = tempfile::tempdir().unwrap();
        let store =
            Store::open(&d.path().join("engine.db"), engine_db::DbOptions::default()).unwrap();
        let (master, placeholder) = ([7_u8; 32], "eyJplace.holder.only");
        let picked = crate::meta::pick_key(
            None,
            || {
                crate::setup_backend::stored_tmdb(&store, &master)
                    .map(swiftly_net::redact::Secret::new)
            },
            Some(swiftly_net::redact::Secret::new(placeholder)),
        );
        let (key, source) = picked.unwrap();
        assert_eq!(source, crate::meta::KeySource::BuiltIn);
        let film = r#"{"id": 603, "media_type": "movie", "title": "Matrix", "popularity": 9.0,
            "vote_count": 100, "release_date": "1999-03-31"}"#;
        let list = format!(r#"{{"results": [{film}]}}"#);
        let mock = Arc::new(
            MockTransport::new()
                .route("search/multi", 200, &list)
                .route("trending/all/week", 200, &list)
                .route("movie/603", 200, film),
        );
        let svc = build_over(
            &store,
            Arc::new(NoSink),
            &master,
            Some((key, Shared(Arc::clone(&mock)))),
            Arc::new(|| 1_700_000_000_000),
        );
        assert!(svc.can_search());
        let user = engine_domain::UserRepo::create(
            &store,
            engine_domain::NewUser {
                name: "alice".into(),
                password_hash: None,
                policy: engine_domain::Policy::default(),
                now: 1,
            },
        )
        .unwrap();
        let (person, admin) = (
            Actor {
                id: user.id,
                admin: false,
            },
            Actor {
                id: user.id,
                admin: true,
            },
        );
        svc.arr_create(
            &admin,
            ArrInput {
                kind: engine_domain::requests::ArrKind::Radarr,
                name: "Radarr".into(),
                url: "http://127.0.0.1:9".into(),
                api_key: Some("test-key".into()),
                profile_id: None,
                root_folder: None,
                is_4k: false,
                is_default: true,
                tags: vec![],
                series_type: None,
                minimum_availability: None,
                extras: Default::default(),
            },
        )
        .unwrap();
        let found = svc.search(&person, "matrix", 1).await.unwrap();
        assert_eq!(found[0].card.tmdb_id, 603);
        assert_eq!(svc.trending(&person).await.unwrap()[0].card.tmdb_id, 603);
        let asked = svc
            .request_title(
                &person,
                RequestKind::Movie,
                603,
                None,
                NewRequest::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            (asked.title.as_str(), asked.state),
            ("Matrix", engine_domain::requests::RequestState::Pending)
        );
        assert!(mock.requests().len() >= 3, "TMDB was asked for each");

        // A build without a key: nothing to search with.
        let none = build_over::<Shared>(
            &store,
            Arc::new(NoSink),
            &master,
            None,
            Arc::new(|| 1_700_000_000_000),
        );
        assert!(!none.can_search());
    }

    // The rule of Swiftly Wish rests while a Seerr holds the requests, and while requests are off.
    #[test]
    fn the_rule_runs_only_while_swiftly_wish_holds_the_requests() {
        use engine_api_seerr::{SeerrLink, Upstream};
        use engine_domain::SettingRepo;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("e.db");
        let store = Store::open(&db, engine_db::DbOptions::default()).unwrap();
        let core = engine_core::Core::new(
            engine_core::Repos::from_one(store.clone()),
            engine_core::CoreConfig {
                server_id: engine_domain::Id::from_bytes([1; 16]),
                server_name: "t".into(),
                quick_connect_enabled: true,
            },
        );
        assert!(wish_is_on(&core, &SeerrLink::fixed(None)));
        let up = Upstream::new(
            "http://127.0.0.1:9",
            "key",
            Arc::new(store.clone()),
            Arc::new(|| 0),
        );
        assert!(!wish_is_on(
            &core,
            &SeerrLink::fixed(Some(Arc::new(up.unwrap())))
        ));
        store
            .set("requests.source", serde_json::json!("off"), 1)
            .unwrap();
        assert!(!wish_is_on(&core, &SeerrLink::fixed(None)));
    }

    #[test]
    fn key_is_created_once_with_private_modes() {
        let d = tempfile::tempdir().unwrap();
        let a = load_master_key(d.path()).unwrap();
        assert_eq!(a.len(), 32);
        assert_eq!(load_master_key(d.path()).unwrap(), a);
        let keys = d.path().join("keys");
        assert_eq!(
            std::fs::metadata(&keys).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let f = keys.join("master.key");
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // No temp file is left behind.
        assert_eq!(std::fs::read_dir(&keys).unwrap().count(), 1);
    }

    #[test]
    fn short_or_loose_or_linked_key_is_a_hard_error() {
        let d = tempfile::tempdir().unwrap();
        let keys = d.path().join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let f = keys.join("master.key");
        std::fs::write(&f, b"short").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            load_master_key(d.path())
                .unwrap_err()
                .contains("wrong size")
        );
        assert_eq!(
            std::fs::read(&f).unwrap(),
            b"short",
            "the file is left alone"
        );

        std::fs::write(&f, [7u8; 32]).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            load_master_key(d.path())
                .unwrap_err()
                .contains("readable by others")
        );

        std::fs::remove_file(&f).unwrap();
        let real = d.path().join("elsewhere");
        std::fs::write(&real, [7u8; 32]).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &f).unwrap();
        assert!(load_master_key(d.path()).is_err());
    }
}
