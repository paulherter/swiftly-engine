//! Connects `POST /swiftly/v1/admin/import/jellyfin` to `engine-import`.

use std::path::Path;
use std::sync::Arc;

use engine_api_swiftly::{
    ImportRequest, ImportRunning, ImportService, ImportWatch, JellyfinImport,
};
use engine_core::advanced::Feature;
use engine_core::settings::{Key, Settings};
use engine_db::Store;
use engine_domain::{EngineError, Id, Result, SettingRepo};
use engine_import::Options;

/// Where people who came over the address of a running Jellyfin had their passwords: `{"url", "until"}`.
const OLD_SIGN_IN: &str = "move.old_sign_in";
/// After this long nobody is asked about any more; whoever has not signed in by then gets an invite link.
const ASKED_FOR_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// Asks the Jellyfin people came from about a password (`engine_core::OldServer`).
pub struct OldSignIn(pub Store);

impl engine_core::OldServer for OldSignIn {
    fn who(&self, name: &str, password: &str) -> Option<Id> {
        let kept = SettingRepo::get(&self.0, OLD_SIGN_IN).ok()??;
        if kept.get("until")?.as_i64()? < crate::now_ms() {
            return None;
        }
        engine_import::who_signs_in(kept.get("url")?.as_str()?, name, password)
            .inspect_err(|e| tracing::info!(error = %e, "the old server could not be asked about a password"))
            .ok()?
    }
}

/// The store, the folder where avatars live (`<config>/avatars`) and the config folder. The
/// import reads ONLY below `<config>/import/` (SECURITY.md 2.26): an admin token must not turn
/// the import into a way to open arbitrary files of the host.
pub struct Importer(
    pub Store,
    pub std::path::PathBuf,
    pub std::path::PathBuf,
    pub engine_import::OwnServer,
    /// `keys/master.key`: opens the saved Seerr link and seals the imported Arr keys.
    pub Vec<u8>,
    /// Which folders may become libraries.
    pub crate::media_host::MediaHost,
    /// The titles of the old server between the steps of one move.
    pub engine_import::Kept,
    /// What keeps the pictures of the titles.
    pub engine_meta::MetaEnv,
    /// Told when an import took over the id of the old server.
    pub engine_core::Core,
);

struct Run(engine_import::Progress);

impl ImportRunning for Run {
    fn at(&self) -> Option<serde_json::Value> {
        serde_json::to_value(self.0.at()?).ok()
    }
    fn cancel(&self) {
        self.0.cancel();
    }
}

/// Where read-only data folders of an old server are mounted (the same place `detect` looks).
pub const RO_IMPORT_ROOT: &str = "/import";

/// The folder an import may read from.
pub fn import_root(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join("import")
}

/// `path` canonicalized (symlinks resolved), and only if it lies inside `<config>/import/`.
pub fn inside_import_dir(
    config_dir: &Path,
    path: &Path,
    field: &'static str,
) -> Result<std::path::PathBuf> {
    let root = std::fs::canonicalize(import_root(config_dir)).map_err(|_| {
        EngineError::invalid(
            field,
            "create the folder <config>/import and put the copy there",
        )
    })?;
    let real = std::fs::canonicalize(path)
        .map_err(|_| EngineError::invalid(field, "not found: put the copy in <config>/import"))?;
    if real.starts_with(&root) {
        Ok(real)
    } else {
        Err(EngineError::invalid(
            field,
            "must be inside <config>/import",
        ))
    }
}

/// A database file for the import. A file inside `<config>/import` is used as it is. A file
/// below `ro_root` (the read-only `/import` mount) is copied into `<config>/import` first (the
/// source is only read, so it stays byte-identical, and SQLite can open the copy even when the
/// mount has no room for a journal). Only files that `detect` lists are accepted; the path is
/// canonicalised, so `..` and symlinks cannot leave the two allowed folders.
pub fn source_db(
    config_dir: &Path,
    ro_root: &Path,
    path: &Path,
    field: &'static str,
) -> Result<std::path::PathBuf> {
    if let Ok(p) = inside_import_dir(config_dir, path, field) {
        return Ok(p);
    }
    let not_allowed = || {
        EngineError::invalid(
            field,
            "must be inside <config>/import, or a database that detect lists below /import",
        )
    };
    let root = std::fs::canonicalize(ro_root).map_err(|_| not_allowed())?;
    let real = std::fs::canonicalize(path).map_err(|_| not_allowed())?;
    let rel = real.strip_prefix(&root).map_err(|_| not_allowed())?;
    if !real.is_file() || !engine_import::is_known_db_file(rel) {
        return Err(not_allowed());
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&real, &mut h);
    let name = real.file_name().ok_or_else(not_allowed)?;
    // A folder of its own, so the files the reader looks for beside the database lie beside the copy.
    let dir =
        import_root(config_dir).join(format!(".staged-{:016x}", std::hash::Hasher::finish(&h)));
    let io = |e: std::io::Error| EngineError::Io(format!("copy of the database: {e}"));
    match std::fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
        _ => {}
    }
    std::fs::create_dir_all(&dir).map_err(io)?;
    let dest = dir.join(name);
    copy_private(&real, &dest).map_err(io)?;
    for suffix in ["-wal", "-shm"] {
        let (mut src, mut dst) = (real.clone().into_os_string(), dest.clone().into_os_string());
        src.push(suffix);
        dst.push(suffix);
        if Path::new(&src).is_file() {
            copy_private(Path::new(&src), Path::new(&dst)).map_err(io)?;
        }
    }
    for (src, name) in engine_import::companions(&real) {
        // Same rule as for the database: nothing outside the mount, also not through a link.
        if std::fs::canonicalize(&src).is_ok_and(|p| p.starts_with(&root)) {
            let dest = dir.join(name);
            if let Some(up) = dest.parent() {
                std::fs::create_dir_all(up).map_err(io)?;
            }
            copy_private(&src, &dest).map_err(io)?;
        }
    }
    inside_import_dir(config_dir, &dest, field)
}

/// Copies a file and makes the copy private and writable (the source is often 0444).
fn copy_private(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Where a Jellyfin keeps the pictures it fetched, seen from its database:
/// `<config>/data/jellyfin.db` and `<config>/metadata/library`. Only in a folder the import may read.
fn jellyfin_pictures(config_dir: &Path, ro_root: &Path, db: &Path) -> Option<std::path::PathBuf> {
    let db = std::fs::canonicalize(db).ok()?;
    let allowed = [import_root(config_dir), ro_root.to_path_buf()];
    let allowed: Vec<_> = allowed
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();
    db.ancestors()
        .skip(1)
        .take(2)
        .filter_map(|d| std::fs::canonicalize(d.join("metadata/library")).ok())
        .find(|d| d.is_dir() && allowed.iter().any(|a| d.starts_with(a)))
}

/// A folder the import reads images from: inside `<config>/import` or the read-only mount.
fn images_source(
    config_dir: &Path,
    ro_root: &Path,
    path: &Path,
    field: &'static str,
) -> Result<std::path::PathBuf> {
    if let Ok(p) = inside_import_dir(config_dir, path, field) {
        return Ok(p);
    }
    let real = std::fs::canonicalize(path).ok();
    let root = std::fs::canonicalize(ro_root).ok();
    match (real, root) {
        (Some(r), Some(root)) if r.starts_with(&root) && r.is_dir() => Ok(r),
        _ => Err(EngineError::invalid(
            field,
            "must be inside <config>/import or /import",
        )),
    }
}

impl JellyfinImport for Importer {
    fn run(
        &self,
        db_file: &Path,
        path_maps: Vec<(String, String)>,
        dry_run: bool,
        images_dir: Option<&Path>,
    ) -> Result<serde_json::Value> {
        self.wait_for_scan(dry_run)?;
        let ro = Path::new(RO_IMPORT_ROOT);
        let db_file = source_db(&self.2, ro, db_file, "dbFile")?;
        let images_dir = images_dir
            .map(|d| images_source(&self.2, ro, d, "imagesDir"))
            .transpose()?;
        let avatars = images_dir.map(|d| engine_import::AvatarOptions {
            images_dir: d,
            store: engine_auth::avatar::AvatarStore::new(self.1.clone()),
            urls: None,
        });
        let report = engine_import::run_with_avatars(
            &self.0,
            &db_file,
            &Options { path_maps, dry_run },
            avatars.as_ref(),
        )?;
        if report.same_server {
            self.8.reload_server_id()?;
        }
        serde_json::to_value(&report).map_err(|e| EngineError::Io(e.to_string()))
    }
}

impl Importer {
    fn progress(&self, watch: &ImportWatch) -> engine_import::Progress {
        let p = engine_import::Progress::with_titles(&self.6);
        watch.follow(Arc::new(Run(p.clone())));
        p
    }

    /// Copies the pictures of the old server beside everything else: nobody waits for it, the titles
    /// show them one after the other.
    fn take_pictures(&self, library: std::path::PathBuf, same: Vec<(Id, Id)>) {
        let job = engine_meta::MetaJob::<engine_meta::NoNet>::new(self.7.clone(), None);
        let run = move || match job.take_over(&library, &same) {
            Ok(taken) => tracing::info!(taken, "pictures of the old server taken over"),
            Err(e) => tracing::warn!(error = %e, "pictures of the old server can not be read"),
        };
        let thread = std::thread::Builder::new().name("old pictures".into());
        if let Err(e) = thread.spawn(run) {
            tracing::warn!(error = %e, "pictures of the old server are not taken over");
        }
    }

    /// People's rights are written once, on the first real run: never while a library that was
    /// just taken over is still being read.
    fn wait_for_scan(&self, dry_run: bool) -> Result<()> {
        if !dry_run && engine_import::waits_for_scan(&self.0)? {
            return Err(EngineError::Busy {
                retry_after: std::time::Duration::from_secs(5),
            });
        }
        Ok(())
    }

    fn request(&self, r: ImportRequest) -> Result<engine_import::Request> {
        use engine_import::{Mode, Source};
        let source = match r.source.as_str() {
            "jellyfin" => Source::Jellyfin,
            "emby" => Source::Emby,
            "plex" => Source::Plex,
            _ => return Err(EngineError::invalid("source", "use jellyfin, emby or plex")),
        };
        let (mode, location) = if r.mode == "file" {
            let f = source_db(
                &self.2,
                Path::new(RO_IMPORT_ROOT),
                Path::new(&r.location),
                "dbFile",
            )?;
            (Mode::File, f.display().to_string())
        } else {
            (Mode::Api, r.location)
        };
        let images_dir = r
            .images_dir
            .as_deref()
            .map(|d| {
                images_source(
                    &self.2,
                    Path::new(RO_IMPORT_ROOT),
                    Path::new(d),
                    "imagesDir",
                )
            })
            .transpose()?;
        Ok(engine_import::Request {
            source,
            mode,
            location,
            token: r.token,
            path_maps: r.path_maps,
            dry_run: r.dry_run,
            images_dir,
            favourites_from_ratings: r.favourites_from_ratings,
        })
    }
}

impl ImportService for Importer {
    fn run(&self, req: ImportRequest) -> Result<serde_json::Value> {
        self.wait_for_scan(req.dry_run)?;
        let progress = self.progress(&req.watch);
        let pictures = (req.source == "jellyfin" && req.mode == "file" && !req.dry_run)
            .then(|| {
                jellyfin_pictures(&self.2, Path::new(RO_IMPORT_ROOT), Path::new(&req.location))
            })
            .flatten();
        let running = (req.source == "jellyfin" && req.mode != "file" && !req.dry_run)
            .then(|| req.location.clone());
        let req = self.request(req)?;
        let avatars = engine_auth::avatar::AvatarStore::new(self.1.clone());
        let report = engine_import::run_request_with(&self.0, &req, Some(&avatars), &progress)?;
        if report.same_server {
            self.8.reload_server_id()?;
        }
        if let Some(url) = running {
            let now = crate::now_ms();
            let kept = serde_json::json!({ "url": url, "until": now + ASKED_FOR_MS });
            SettingRepo::set(&self.0, OLD_SIGN_IN, kept, now)?;
        }
        if let Some(library) = pictures {
            self.take_pictures(library, report.same.clone());
        }
        serde_json::to_value(&report).map_err(|e| EngineError::Io(e.to_string()))
    }

    fn libraries(&self, req: ImportRequest) -> Result<(serde_json::Value, Vec<Id>)> {
        let progress = self.progress(&req.watch);
        let req_leave_out = req.leave_out.clone();
        let req = self.request(req)?;
        let settings = Settings::new(Arc::new(self.0.clone()));
        let setup = engine_import::LibrarySetup {
            folders: &self.5,
            path_maps: req.path_maps.clone(),
            dry_run: req.dry_run,
            books: settings.get_bool(Key::AdvancedFeatures)?
                || settings
                    .get_string(Key::AdvancedKeep)?
                    .split(',')
                    .any(|n| Feature::from_name(n.trim()) == Some(Feature::Books)),
            language: crate::meta::server_language(),
            language_fixed: crate::meta::language_is_fixed(),
            named: self.5.named_libraries,
            leave_out: req_leave_out,
            first_run: settings.get_bool(Key::SetupPending)?,
        };
        let (report, scan) =
            engine_import::libraries_request_with(&self.0, &req, &setup, &progress)?;
        let report = serde_json::to_value(&report).map_err(|e| EngineError::Io(e.to_string()))?;
        Ok((report, scan))
    }

    fn waiting(&self) -> Result<bool> {
        engine_import::waits_for_scan(&self.0)
    }

    fn detect(&self) -> Result<serde_json::Value> {
        let found = engine_import::detect(&engine_import::DetectOptions::standard(
            &[import_root(&self.2)],
            self.3.clone(),
        ));
        Ok(serde_json::json!({ "found": found }))
    }

    fn seerr(
        &self,
        dry_run: bool,
        url: Option<String>,
        key: Option<String>,
    ) -> Result<serde_json::Value> {
        // One real run a minute: it reads a whole Seerr and writes in one go. A preview never
        // counts, and a run that failed gives its slot back, so preview then import just works.
        static LAST_RUN: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        let now = crate::now_ms();
        let last = LAST_RUN.load(std::sync::atomic::Ordering::Relaxed);
        if !dry_run {
            if now - last < 60_000 {
                return Err(EngineError::Busy {
                    retry_after: std::time::Duration::from_millis((60_000 - (now - last)) as u64),
                });
            }
            LAST_RUN.store(now, std::sync::atomic::Ordering::Relaxed);
        }
        let (url, key) = match (url, key) {
            (Some(u), Some(k)) => (u, k),
            _ => crate::setup_backend::stored_seerr(&self.0, &self.4).ok_or_else(|| {
                EngineError::invalid("url", "connect Seerr first: address and API key")
            })?,
        };
        let seal = engine_requests::crypto::Seal::new(&self.4);
        let report = engine_import::run_seerr(
            &self.0,
            &engine_import::SeerrRequest { url, key, dry_run },
            &seal,
        )
        .inspect_err(|_| {
            if !dry_run {
                LAST_RUN.store(last, std::sync::atomic::Ordering::Relaxed);
            }
        })?;
        serde_json::to_value(&report).map_err(|e| EngineError::Io(e.to_string()))
    }

    fn suggest(&self, req: ImportRequest) -> Result<serde_json::Value> {
        let req = self.request(req)?;
        let s = engine_import::suggest_request(&self.0, &req)?;
        Ok(serde_json::json!({ "suggestions": s }))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn config() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("import/avatars")).unwrap();
        std::fs::write(d.path().join("import/jellyfin.db"), b"x").unwrap();
        std::fs::write(d.path().join("secret.db"), b"x").unwrap();
        d
    }

    #[test]
    fn files_inside_the_import_folder_pass() {
        let d = config();
        let f = d.path().join("import/jellyfin.db");
        assert!(inside_import_dir(d.path(), &f, "dbFile").is_ok());
        let dir = d.path().join("import/avatars");
        assert!(inside_import_dir(d.path(), &dir, "imagesDir").is_ok());
    }

    #[test]
    fn paths_outside_dotdot_and_siblings_are_refused() {
        let d = config();
        for p in [
            d.path().join("secret.db"),
            d.path().join("import/../secret.db"),
            "/etc/passwd".into(),
            // A sibling that merely starts with the same letters.
            d.path().join("import-jellyfin.db"),
        ] {
            assert!(inside_import_dir(d.path(), &p, "dbFile").is_err(), "{p:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_import_folder_is_refused() {
        let d = config();
        let link = d.path().join("import/evil.db");
        std::os::unix::fs::symlink(d.path().join("secret.db"), &link).unwrap();
        assert!(inside_import_dir(d.path(), &link, "dbFile").is_err());
        let dirlink = d.path().join("import/out");
        std::os::unix::fs::symlink(d.path(), &dirlink).unwrap();
        assert!(inside_import_dir(d.path(), &dirlink.join("secret.db"), "dbFile").is_err());
    }

    #[test]
    fn a_missing_import_folder_says_what_to_create() {
        let d = tempfile::tempdir().unwrap();
        let e = inside_import_dir(d.path(), &d.path().join("x.db"), "dbFile").unwrap_err();
        assert!(format!("{e:?}").contains("<config>/import"), "{e:?}");
    }

    fn ro_world() -> (tempfile::TempDir, std::path::PathBuf) {
        let d = config();
        let ro = d.path().join("ro-import");
        std::fs::create_dir_all(ro.join("jellyfin")).unwrap();
        std::fs::write(ro.join("jellyfin/jellyfin.db"), b"jelly").unwrap();
        std::fs::write(ro.join("jellyfin/notes.txt"), b"x").unwrap();
        (d, ro)
    }

    fn hash(p: &Path) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::fs::read(p).unwrap().hash(&mut h);
        format!("{:x}", h.finish())
    }

    #[test]
    fn the_pictures_of_a_jellyfin_are_found_beside_its_database_and_nowhere_else() {
        let (ours, old) = (config(), tempfile::tempdir().unwrap());
        let pictures = old.path().join("metadata/library");
        std::fs::create_dir_all(&pictures).unwrap();
        std::fs::create_dir_all(old.path().join("data")).unwrap();
        let db = old.path().join("data/jellyfin.db");
        std::fs::write(&db, b"x").unwrap();
        let found = jellyfin_pictures(ours.path(), old.path(), &db);
        assert_eq!(found, Some(std::fs::canonicalize(&pictures).unwrap()));
        let elsewhere = tempfile::tempdir().unwrap();
        assert_eq!(
            jellyfin_pictures(ours.path(), elsewhere.path(), &db),
            None,
            "outside of what the import may read"
        );
    }

    #[test]
    fn a_detected_db_below_the_read_only_mount_is_copied_and_the_source_stays() {
        let (d, ro) = ro_world();
        let src = ro.join("jellyfin/jellyfin.db");
        let before = hash(&src);
        // A read-only source (the mount is `:ro`, files are often 0444) must not break a second run.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o444)).unwrap();
        }
        let got = source_db(d.path(), &ro, &src, "dbFile").unwrap();
        assert!(got.starts_with(std::fs::canonicalize(d.path().join("import")).unwrap()));
        assert_eq!(std::fs::read(&got).unwrap(), b"jelly");
        // a second call reuses the same copy
        assert_eq!(source_db(d.path(), &ro, &src, "dbFile").unwrap(), got);
        assert_eq!(hash(&src), before);
    }

    /// What the reader looks for beside the database comes along: the conversion setting, and the
    /// second database of Jellyfin 10.7 to 10.10. A link that leaves the mount does not.
    #[test]
    fn the_copy_brings_the_files_that_belong_to_the_database() {
        let (d, ro) = ro_world();
        let jf = ro.join("full");
        std::fs::create_dir_all(jf.join("data")).unwrap();
        std::fs::create_dir_all(jf.join("config")).unwrap();
        std::fs::write(jf.join("data/jellyfin.db"), b"users").unwrap();
        std::fs::write(jf.join("data/library.db"), b"titles").unwrap();
        std::fs::write(jf.join("data/library.db-wal"), b"open").unwrap();
        std::fs::write(jf.join("config/encoding.xml"), b"<x/>").unwrap();
        let got = source_db(d.path(), &ro, &jf.join("data/jellyfin.db"), "dbFile").unwrap();
        let beside = |n: &str| std::fs::read(got.with_file_name(n)).ok();
        assert_eq!(beside("library.db").as_deref(), Some(&b"titles"[..]));
        assert_eq!(beside("library.db-wal").as_deref(), Some(&b"open"[..]));
        assert_eq!(beside("encoding.xml").as_deref(), Some(&b"<x/>"[..]));
        // The copy is not offered as another old server.
        let found = engine_import::detect(&engine_import::DetectOptions {
            folders: vec![import_root(d.path())],
            hosts: vec![],
            ports: vec![],
            ..Default::default()
        });
        // (`config()` puts one database there itself.)
        assert!(
            !found.iter().any(|f| f.location.contains(".staged-")),
            "{found:?}"
        );
        #[cfg(unix)]
        {
            let out = d.path().join("outside");
            std::fs::create_dir_all(&out).unwrap();
            std::fs::write(out.join("encoding.xml"), b"secret").unwrap();
            std::fs::remove_dir_all(jf.join("config")).unwrap();
            std::os::unix::fs::symlink(&out, jf.join("config")).unwrap();
            let got = source_db(d.path(), &ro, &jf.join("data/jellyfin.db"), "dbFile").unwrap();
            assert!(!got.with_file_name("encoding.xml").exists());
        }
    }

    #[test]
    fn the_read_only_mount_refuses_files_detect_does_not_list_and_escapes() {
        let (d, ro) = ro_world();
        std::fs::write(d.path().join("secret.db"), b"s").unwrap();
        for p in [
            ro.join("jellyfin/notes.txt"),
            ro.join("jellyfin/../../secret.db"),
            d.path().join("secret.db"),
            "/etc/passwd".into(),
        ] {
            assert!(source_db(d.path(), &ro, &p, "dbFile").is_err(), "{p:?}");
        }
        #[cfg(unix)]
        {
            let link = ro.join("jellyfin/data");
            std::fs::create_dir_all(&link).unwrap();
            std::os::unix::fs::symlink(d.path().join("secret.db"), link.join("jellyfin.db"))
                .unwrap();
            assert!(source_db(d.path(), &ro, &link.join("jellyfin.db"), "dbFile").is_err());
        }
    }
}
