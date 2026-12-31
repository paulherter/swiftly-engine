//! What the first-run wizard may do on this host: list and browse media folders under the allowed
//! roots, add libraries, find old servers' data, keep the Seerr and TMDB keys sealed.
//!
//! Every folder the client names goes through `MediaHost::resolve` first.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_api_swiftly::{
    Browse, BrowseEntry, FolderInfo, ImportSource, LibraryInput, MetadataChoice, ProbeFuture,
    SavedLibraries, SeerrProbe, SetupBackend,
};
use engine_core::settings::{Key, Settings};
use engine_db::Store;
use engine_domain::{EngineError, LibraryKind, LibraryRepo, NewLibrary, Result};
use engine_requests::crypto::Seal;
use swiftly_naming::FileKind;

use crate::detect;
use crate::media_host::MediaHost;

pub(crate) const SEERR_AAD: &[u8] = b"setup:seerr";
pub(crate) const TMDB_AAD: &[u8] = b"setup:tmdb";
/// Folder names of NAS systems that are never media.
const SKIP: &[&str] = &[
    "lost+found",
    "@eaDir",
    "#recycle",
    "$RECYCLE.BIN",
    "System Volume Information",
];
const MAX_FOLDERS: usize = 200;
const MAX_ENTRIES: usize = 1000;

pub struct Backend {
    store: Store,
    host: MediaHost,
    config_dir: PathBuf,
    seal: Seal,
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
}

fn invalid(field: &'static str, msg: &str) -> EngineError {
    EngineError::invalid(field, msg)
}

pub(crate) fn hex(b: &[u8]) -> String {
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

fn hidden_or_system(name: &str) -> bool {
    name.starts_with('.') || SKIP.contains(&name)
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

impl Backend {
    pub fn new(store: Store, cfg: &crate::Config, master: &[u8]) -> Self {
        Backend::with_base(store, cfg, master, PathBuf::from("/"))
    }

    pub fn with_base(store: Store, cfg: &crate::Config, master: &[u8], base: PathBuf) -> Self {
        Backend {
            store,
            host: MediaHost::with_base(cfg, base),
            config_dir: cfg.config_dir.clone(),
            seal: Seal::new(master),
            clock: Arc::new(Instant::now),
        }
    }

    fn settings(&self) -> Settings {
        Settings::new(Arc::new(self.store.clone()))
    }

    fn now(&self) -> i64 {
        crate::now_ms()
    }

    fn candidates(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for (root, container) in self.host.roots() {
            if !container {
                out.push(root);
                continue;
            }
            if let Ok(rd) = std::fs::read_dir(&root) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !hidden_or_system(&name) && is_real_dir(&e.path()) {
                        out.push(e.path());
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out.truncate(MAX_FOLDERS);
        out
    }
}

/// Media files of the folder's kind below `dir` (books, audio for music, else video) and outside
/// `without`, at most 4 levels deep. The wizard ticks a folder by this number. When it is `late` it
/// is a lower limit.
fn count_media(
    dir: &Path,
    kind: LibraryKind,
    without: &[&PathBuf],
    late: &dyn Fn() -> bool,
) -> u32 {
    let (mut n, mut seen) = (0u32, 0u32);
    let mut level = vec![dir.to_path_buf()];
    for _ in 0..4 {
        let mut next = Vec::new();
        for d in &level {
            let Ok(rd) = std::fs::read_dir(d) else {
                continue;
            };
            for e in rd.flatten() {
                seen += 1;
                if seen > COUNT_AT_LEAST && late() {
                    return n;
                }
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if !without.contains(&&e.path()) {
                        next.push(e.path());
                    }
                } else if ft.is_file() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let ext = Path::new(&name)
                        .extension()
                        .and_then(|x| x.to_str())
                        .unwrap_or("");
                    let counts = match kind {
                        LibraryKind::Books => ["epub", "pdf", "mobi", "azw", "azw3", "m4b"]
                            .iter()
                            .any(|b| ext.eq_ignore_ascii_case(b)),
                        LibraryKind::Music => {
                            swiftly_naming::extension_kind(ext) == FileKind::Audio
                        }
                        _ => swiftly_naming::extension_kind(ext) == FileKind::Video,
                    };
                    if counts {
                        n += 1;
                    }
                }
            }
        }
        level = next;
    }
    n
}

fn kind_str(k: LibraryKind) -> &'static str {
    match k {
        LibraryKind::Shows => "shows",
        LibraryKind::Music => "music",
        LibraryKind::Photos => "photos",
        LibraryKind::Books => "books",
        LibraryKind::Mixed => "mixed",
        _ => "movies",
    }
}

/// The folders of one answer are not counted for longer, all together.
const COUNT_FOR: Duration = Duration::from_secs(5);
/// So many entries of each folder are looked at however slow the disk is.
const COUNT_AT_LEAST: u32 = 5000;

impl SetupBackend for Backend {
    fn folders(&self) -> Result<Vec<FolderInfo>> {
        let libs = LibraryRepo::list(&self.store)?;
        let left_out = engine_import::left_out_folders(&self.store)?;
        let until = (self.clock)() + COUNT_FOR;
        let late = || (self.clock)() > until;
        Ok(self
            .candidates()
            .into_iter()
            .filter_map(|p| {
                // A folder around a chosen library (taken over from an old server): only what no
                // library has is left to choose, and nobody asked for it yet.
                let inside: Vec<&PathBuf> = libs
                    .iter()
                    .filter(|l| l.kind_chosen)
                    .flat_map(|l| &l.roots)
                    .filter(|r| **r != p && r.starts_with(&p))
                    .collect();
                let name = p.file_name().map_or_else(
                    || p.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let readable = std::fs::read_dir(&p).is_ok();
                let library = libs.iter().find(|l| l.kind_chosen && l.roots.contains(&p));
                let (kind, video_count) = if let Some(l) = library {
                    // Its kind is decided: count what is there, but never offer another guess.
                    (
                        l.kind,
                        if readable {
                            count_media(&p, l.kind, &inside, &late)
                        } else {
                            0
                        },
                    )
                } else if readable {
                    let kind = detect::kind_of_folder(&name, &p).unwrap_or(LibraryKind::Movies);
                    (kind, count_media(&p, kind, &inside, &late))
                } else {
                    (LibraryKind::Movies, 0)
                };
                let any = [LibraryKind::Movies, LibraryKind::Music, LibraryKind::Books];
                if library.is_none()
                    && !inside.is_empty()
                    && any.iter().all(|k| count_media(&p, *k, &inside, &late) == 0)
                {
                    return None;
                }
                Some(FolderInfo {
                    left_out: library.is_none() && (!inside.is_empty() || left_out.contains(&p)),
                    path: p.display().to_string(),
                    name: library.map_or(name, |l| l.name.clone()),
                    kind: kind_str(kind).into(),
                    video_count,
                    readable,
                })
            })
            .collect())
    }

    fn browse(&self, path: Option<&Path>) -> Result<Browse> {
        let roots = self.host.roots();
        let Some(p) = path else {
            return Ok(Browse {
                path: None,
                parent: None,
                entries: roots
                    .iter()
                    .map(|(r, _)| BrowseEntry {
                        name: r.display().to_string(),
                        path: r.display().to_string(),
                        readable: std::fs::read_dir(r).is_ok(),
                    })
                    .collect(),
            });
        };
        let real = self.host.resolve(p)?;
        let mut entries: Vec<BrowseEntry> = std::fs::read_dir(&real)
            .map_err(|_| invalid("path", "this folder can not be read"))?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                (!hidden_or_system(&name) && is_real_dir(&e.path())).then(|| BrowseEntry {
                    readable: std::fs::read_dir(e.path()).is_ok(),
                    path: e.path().display().to_string(),
                    name,
                })
            })
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries.truncate(MAX_ENTRIES);
        let parent = real
            .parent()
            .filter(|up| roots.iter().any(|(r, _)| up.starts_with(r)))
            .map(|up| up.display().to_string());
        Ok(Browse {
            path: Some(real.display().to_string()),
            parent,
            entries,
        })
    }

    fn save_libraries(
        &self,
        libs: Vec<LibraryInput>,
        leave: Vec<String>,
    ) -> Result<SavedLibraries> {
        // Check everything first: a bad folder in the list changes nothing.
        let mut checked = Vec::new();
        for l in libs {
            let real = self.host.resolve(Path::new(&l.path))?;
            let kind = match l.kind.as_str() {
                "shows" => LibraryKind::Shows,
                "music" => LibraryKind::Music,
                "photos" => LibraryKind::Photos,
                "books" => LibraryKind::Books,
                "mixed" => LibraryKind::Mixed,
                _ => LibraryKind::Movies,
            };
            checked.push((l.name.trim().to_owned(), kind, real));
        }
        let mut left = Vec::new();
        for p in leave {
            let real = self.host.resolve(Path::new(&p))?;
            if !checked.iter().any(|(_, _, root)| *root == real) {
                left.push(real);
            }
        }
        if !left.is_empty() {
            LibraryRepo::leave_out(&self.store, left)?;
        }
        let existing = LibraryRepo::list(&self.store)?;
        let (mut new, mut retype, mut changed) = (Vec::new(), Vec::new(), Vec::new());
        for (name, kind, root) in checked {
            if let Some(l) = existing.iter().find(|l| l.roots.contains(&root)) {
                // Boot already made this library from the folder: the type the admin picked
                // still counts (the folder keeps its library, name and history).
                // The wizard has no word for every kind (music videos show as movies): what it sent
                // back unchanged is no choice.
                if !(l.kind_chosen && kind_str(l.kind) == kind_str(kind)) {
                    retype.push((l.id, kind));
                    if l.kind != kind {
                        changed.push(l.id);
                    }
                }
                continue;
            }
            // A library around it gives the folder away: its titles are not to be there twice.
            let around = |l: &&engine_domain::Library| l.roots.iter().any(|r| root.starts_with(r));
            for l in existing.iter().filter(around) {
                if !changed.contains(&l.id) {
                    changed.push(l.id);
                }
            }
            new.push(NewLibrary {
                name,
                kind,
                roots: vec![root],
                language: None,
                country: None,
                music_enabled: kind == LibraryKind::Music,
                now: self.now(),
            });
        }
        // One transaction: every library gets its type and `kind_chosen` (the boot sniffer must
        // never guess a person's choice away), or nothing changes.
        let created = LibraryRepo::save_choices(&self.store, new, retype)?;
        Ok(SavedLibraries { created, changed })
    }

    fn import_sources(&self) -> Result<Vec<ImportSource>> {
        let mut out = Vec::new();
        for rel in [
            "jellyfin.db",
            "data/jellyfin.db",
            "jellyfin/jellyfin.db",
            "jellyfin/data/jellyfin.db",
        ] {
            let cand = crate::jellyfin_import::import_root(&self.config_dir).join(rel);
            if !cand.is_file() {
                continue;
            }
            // Resolved inside `<config>/import` (symlinks out are refused), then read read-only.
            let Ok(real) =
                crate::jellyfin_import::inside_import_dir(&self.config_dir, &cand, "path")
            else {
                continue;
            };
            // An older database (no `Users` table) is left out; the import itself explains why.
            if let Ok((users, items)) = engine_import::probe_jellyfin(&real) {
                out.push(ImportSource {
                    kind: "jellyfin".into(),
                    path: real.display().to_string(),
                    version: "10.11".into(),
                    users,
                    items,
                });
            }
        }
        Ok(out)
    }

    fn save_metadata(&self, language: &str, country: &str, tmdb_key: Option<&str>) -> Result<()> {
        let (s, now) = (self.settings(), self.now());
        let in_use = |l: String| {
            if l.is_empty() {
                crate::meta::server_language()
            } else {
                Some(l)
            }
        };
        let before = in_use(s.get_string(Key::MetadataLanguage)?);
        s.set_string(Key::MetadataLanguage, language, now)?;
        s.set_string(Key::MetadataCountry, country, now)?;
        // The first scan is long under way: texts it fetched in another language come again.
        let short =
            |l: Option<String>| l.map(|l| l.split(['-', '_']).next().unwrap_or(&l).to_lowercase());
        if short(before) != short(in_use(language.to_owned())) {
            self.store
                .db()
                .write_blocking(|tx| engine_db::repo::library::forget_metadata(tx, None))?;
        }
        if let Some(k) = tmdb_key {
            s.set_string(Key::TmdbKeySealed, &hex(&self.seal.seal(k, TMDB_AAD)), now)?;
        }
        Ok(())
    }

    fn metadata(&self) -> Result<MetadataChoice> {
        let s = self.settings();
        let language = s.get_string(Key::MetadataLanguage)?;
        Ok(MetadataChoice {
            chosen: !language.is_empty(),
            language,
            country: s.get_string(Key::MetadataCountry)?,
        })
    }

    fn seerr_save(&self, url: &str, key: &str) -> Result<()> {
        let base = engine_requests::net::parse_base_url(url).map_err(|e| invalid("url", &e))?;
        let (s, now) = (self.settings(), self.now());
        s.set_string(Key::SeerrUrl, base.as_str().trim_end_matches('/'), now)?;
        s.set_string(
            Key::SeerrKeySealed,
            &hex(&self.seal.seal(key, SEERR_AAD)),
            now,
        )
    }

    fn seerr_saved(&self) -> Result<Option<String>> {
        let url = self.settings().get_string(Key::SeerrUrl)?;
        Ok(Some(url).filter(|u| !u.is_empty()))
    }

    fn seerr_test(&self, url: String, key: String) -> ProbeFuture {
        Box::pin(async move {
            let p = engine_api_seerr::probe(&url, &key).await;
            SeerrProbe {
                ok: p.ok,
                version: p.version,
                reason: p.reason,
                media_server: p.media_server,
                media_server_id: p.media_server_id,
            }
        })
    }
}

/// The Seerr link saved by the wizard: `(url, key)`, or `None` (nothing saved, or the master key
/// changed so the sealed key does not open).
pub fn stored_seerr(store: &Store, master: &[u8]) -> Option<(String, String)> {
    let s = Settings::new(Arc::new(store.clone()));
    let url = s.get_string(Key::SeerrUrl).ok().filter(|u| !u.is_empty())?;
    let blob = unhex(&s.get_string(Key::SeerrKeySealed).ok()?)?;
    let key = Seal::new(master).open(&blob, SEERR_AAD)?;
    Some((url, key))
}

/// The TMDB key saved on the settings page or by the wizard, sealed in the database.
pub struct TmdbStore {
    settings: Settings,
    seal: Seal,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    built_in: bool,
}

impl TmdbStore {
    /// True when this release has a built-in key that TMDB falls back to without a saved one.
    pub fn with_built_in(mut self, on: bool) -> Self {
        self.built_in = on;
        self
    }

    pub fn new(store: &Store, master: &[u8], clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        TmdbStore {
            settings: Settings::new(Arc::new(store.clone())),
            seal: Seal::new(master),
            clock,
            built_in: false,
        }
    }
}

impl engine_api_swiftly::TmdbKeyStore for TmdbStore {
    fn is_set(&self) -> Result<bool> {
        Ok(!self.settings.get_string(Key::TmdbKeySealed)?.is_empty())
    }

    fn built_in(&self) -> bool {
        self.built_in
    }

    fn set(&self, key: &str) -> Result<()> {
        self.settings.set_string(
            Key::TmdbKeySealed,
            &hex(&self.seal.seal(key, TMDB_AAD)),
            (self.clock)(),
        )
    }

    fn clear(&self) -> Result<()> {
        self.settings
            .set_string(Key::TmdbKeySealed, "", (self.clock)())
    }
}

/// The TMDB key saved in the database (settings page or wizard), or `None` (nothing saved, or the
/// master key changed so the sealed key does not open).
pub fn stored_tmdb(store: &Store, master: &[u8]) -> Option<String> {
    let s = Settings::new(Arc::new(store.clone()));
    let blob = unhex(&s.get_string(Key::TmdbKeySealed).ok()?)?;
    Seal::new(master).open(&blob, TMDB_AAD)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod count_tests {
    use super::*;

    #[test]
    fn a_big_folder_is_counted_to_its_end() {
        let d = tempfile::tempdir().unwrap();
        for n in 0..5200 {
            std::fs::write(d.path().join(format!("{n}.mkv")), "").unwrap();
        }
        let sub = d.path().join("more");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("last.mkv"), "").unwrap();
        assert_eq!(
            count_media(d.path(), LibraryKind::Movies, &[], &|| false),
            5201
        );
    }

    #[test]
    fn a_slow_disk_is_not_counted_for_ever() {
        let d = tempfile::tempdir().unwrap();
        for n in 0..5100 {
            std::fs::write(d.path().join(format!("{n}.mkv")), "").unwrap();
        }
        let n = count_media(d.path(), LibraryKind::Movies, &[], &|| true);
        assert_eq!(n, COUNT_AT_LEAST);
    }

    /// The person waits for the whole list, not for one folder of it.
    #[test]
    fn all_folders_of_one_answer_share_the_time() {
        let d = tempfile::tempdir().unwrap();
        let media = d.path().join("media");
        for folder in ["a", "b", "c", "d"] {
            let films = media.join(folder);
            std::fs::create_dir_all(&films).unwrap();
            for n in 0..5300 {
                std::fs::write(films.join(format!("{n}.mkv")), "").unwrap();
            }
        }
        let store = Store::open(&d.path().join("e.db"), engine_db::DbOptions::default()).unwrap();
        let cfg = crate::Config {
            config_dir: d.path().join("config"),
            media_dir: media.clone(),
            ..crate::Config::default()
        };
        let mut backend = Backend::with_base(store, &cfg, &[7; 32], d.path().to_path_buf());
        // A slow disk: a hundredth of a second goes by at every look at the clock.
        let (start, looks) = (Instant::now(), std::sync::atomic::AtomicU32::new(0));
        backend.clock = Arc::new(move || {
            let n = looks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            start + Duration::from_millis(10) * n
        });
        let counted: Vec<u32> = backend
            .folders()
            .unwrap()
            .iter()
            .map(|f| f.video_count)
            .collect();
        assert_eq!(counted.len(), 4);
        assert_eq!(counted[0], 5300);
        assert!((5100..5300).contains(&counted[1]), "{counted:?}");
        assert_eq!(counted[2..], [COUNT_AT_LEAST; 2]);
    }
}
