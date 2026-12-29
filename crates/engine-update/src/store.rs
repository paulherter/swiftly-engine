//! The folder `<config>/updates`:
//!
//! ```text
//! updates/<version>/swiftly-engine         the binary (mode 0755)
//! updates/<version>/manifest.json          the signed manifest
//! updates/<version>/manifest.json.sig      its signature
//! updates/<version>/spare/                 a second copy of these three files, against bit rot
//! updates/<version>/new                    it never came up so far (the launcher removes it)
//! updates/<version>/again                  installed by hand after somebody went back from it
//! updates/<version>/snapshot               name of the database backup made before the update
//! updates/.partial-<version>/              a download in progress
//! updates/state.json                       versions that started well or badly (the launcher writes it)
//! updates/ready                            the engine writes "<version> <schema>" when it is up
//! updates/lock                             held by the launcher while it runs the server
//! updates/problem                          why the last copy of the database failed (engine to engine)
//! updates/restart                          the engine writes it before it ends itself for an update
//! ```
//!
//! A version directory appears only by an atomic rename of a complete, verified `.partial-*`
//! directory, so a crash never leaves a half-written release that looks usable. The launcher checks
//! it again before every start.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cut;
use crate::manifest::{Manifest, ManifestError};

pub const BINARY: &str = "swiftly-engine";
pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.json.sig";
pub const SNAPSHOT: &str = "snapshot";
pub const NEW: &str = "new";
pub const SPARE: &str = "spare";
/// Installed by hand after somebody went back from this version: which going back it overrides.
pub const AGAIN: &str = "again";

/// Where things are.
#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    #[must_use]
    pub fn new(config_dir: &Path) -> Self {
        Layout {
            root: config_dir.join("updates"),
        }
    }

    /// The directory of a version. `None` for text that is not a plain version (no path tricks).
    #[must_use]
    pub fn version_dir(&self, version: &str) -> Option<PathBuf> {
        let v = crate::version::parse(version)?.to_string();
        Some(self.root.join(v))
    }

    #[must_use]
    pub fn partial_dir(&self, version: &str) -> Option<PathBuf> {
        let v = crate::version::parse(version)?.to_string();
        Some(self.root.join(format!(".partial-{v}")))
    }

    /// Removes a version. One rename takes it out of sight first, so a half-deleted folder never
    /// looks like a version.
    pub fn discard(&self, version: &str) {
        let (Some(dir), Some(away)) = (self.version_dir(version), self.partial_dir(version)) else {
            return;
        };
        let _ = fs::remove_dir_all(&away);
        cut::step();
        let gone = if fs::rename(&dir, &away).is_ok() {
            away
        } else {
            dir
        };
        if let Ok(d) = fs::File::open(&self.root) {
            let _ = d.sync_all();
        }
        cut::step();
        let _ = fs::remove_dir_all(gone);
        cut::step();
    }

    #[must_use]
    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    #[must_use]
    pub fn lock_file(&self) -> PathBuf {
        self.root.join("lock")
    }

    #[must_use]
    pub fn ready_file(&self) -> PathBuf {
        self.root.join("ready")
    }

    #[must_use]
    pub fn problem_file(&self) -> PathBuf {
        self.root.join("problem")
    }

    #[must_use]
    pub fn restart_file(&self) -> PathBuf {
        self.root.join("restart")
    }

    /// [`Layout::versions`], but a folder that can not be read is an error, not empty.
    ///
    /// # Errors
    /// Any I/O error but a missing folder.
    pub fn scan(&self) -> std::io::Result<Vec<String>> {
        let rd = match fs::read_dir(&self.root) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for e in rd {
            let e = e?;
            if let Some(n) = e.file_name().to_str()
                && !n.starts_with('.')
                && crate::version::parse(n).is_some()
                && e.file_type()?.is_dir()
            {
                out.push(n.to_owned());
            }
        }
        Ok(out)
    }

    /// The version directories, names that parse as versions only.
    #[must_use]
    pub fn versions(&self) -> Vec<String> {
        self.scan().unwrap_or_default()
    }
}

/// What the launcher learned about versions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Versions that did not start; never tried again.
    #[serde(default)]
    pub bad: Vec<Bad>,
    /// Versions that started well once.
    #[serde(default)]
    pub good: Vec<String>,
    /// The new version whose first start has begun and has no result yet.
    #[serde(default)]
    pub trying: Option<Trial>,
    /// The rollback that is not proven yet: no other version starts before the database is back.
    #[serde(default)]
    pub back: Option<Back>,
    /// The last update that came up.
    #[serde(default)]
    pub last: Option<Last>,
    /// The database schema each version works with, as it said when it came up.
    #[serde(default)]
    pub schemas: std::collections::BTreeMap<String, u32>,
    /// A version that failed for a reason that passes (a full disk): it may be tried again.
    #[serde(default)]
    pub postponed: Option<Bad>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Back {
    /// The version that failed.
    pub version: String,
    /// The backup to put back.
    pub snapshot: String,
    /// `restore-pending.db` is complete; when it is gone after that, an engine has taken it over.
    #[serde(default)]
    pub staged: bool,
    /// The administrator chose it (`go-back`); the version did nothing wrong.
    #[serde(default)]
    pub chosen: bool,
    /// The version never came up: its database holds nothing new.
    #[serde(default)]
    pub unused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub version: String,
    /// The copy of the database from right before the update.
    pub snapshot: String,
    /// The update changed the database so that the version before can not use it.
    pub changed: bool,
    /// Starts that did not end well so far.
    #[serde(default)]
    pub starts: u32,
    /// It ran long enough: a later crash is not the update's business.
    #[serde(default)]
    pub settled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trial {
    pub version: String,
    /// The backup to put back when it fails.
    pub snapshot: String,
    /// How often it was started.
    pub starts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bad {
    pub version: String,
    /// `crashed`, `not_ready`, `wrong_version`, `refused` or [`GONE_BACK`].
    pub reason: String,
    /// Unix seconds.
    pub at: u64,
}

/// Somebody went back from it on purpose: no fault. The button installs it again, nothing else does.
pub const GONE_BACK: &str = "gone_back";

impl State {
    #[must_use]
    pub fn is_bad(&self, version: &str) -> bool {
        self.entry(version).is_some()
    }

    fn entry(&self, version: &str) -> Option<&Bad> {
        self.bad.iter().find(|b| b.version == version)
    }

    /// When somebody went back from this version on purpose (and it did not fail since).
    #[must_use]
    pub fn left_at(&self, version: &str) -> Option<u64> {
        self.entry(version)
            .filter(|b| b.reason == GONE_BACK)
            .map(|b| b.at)
    }

    #[must_use]
    pub fn is_good(&self, version: &str) -> bool {
        self.good.iter().any(|g| g == version)
    }

    pub fn mark_bad(&mut self, version: &str, reason: &str, at: u64) {
        // The last word counts, and it is always a new one ([`AGAIN`] names it).
        let at = self.entry(version).map_or(at, |b| at.max(b.at + 1));
        self.bad.retain(|b| b.version != version);
        self.bad.push(Bad {
            version: version.to_owned(),
            reason: reason.to_owned(),
            at,
        });
        self.good.retain(|g| g != version);
    }

    pub fn mark_good(&mut self, version: &str) {
        self.bad.retain(|b| b.version != version);
        if !self.is_good(version) {
            self.good.push(version.to_owned());
        }
    }

    /// Reads the file; a missing or unreadable file is an empty state.
    #[must_use]
    pub fn load(layout: &Layout) -> State {
        State::read(layout).unwrap_or_default()
    }

    /// Reads the file; a missing or damaged one is an empty state.
    ///
    /// # Errors
    /// The file is there and can not be read.
    pub fn read(layout: &Layout) -> std::io::Result<State> {
        match fs::read(layout.state_file()) {
            Ok(b) => Ok(serde_json::from_slice(&b).unwrap_or_default()),
            // A folder in its place never becomes readable: waiting for it would end every start.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::IsADirectory
                ) =>
            {
                Ok(State::default())
            }
            Err(e) => Err(e),
        }
    }

    /// Writes the file atomically.
    ///
    /// # Errors
    /// Any I/O error.
    pub fn save(&self, layout: &Layout) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        write_atomic(&layout.state_file(), &bytes, 0o644)
    }
}

/// Writes `bytes` to a temp file next to `path`, syncs it and renames it over `path`.
///
/// # Errors
/// Any I/O error; the old file is untouched then.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    cut::room()?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent"))?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    cut::step();
    fs::rename(&tmp, path)?;
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    cut::step();
    Ok(())
}

/// Why a stored version is not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unusable {
    /// A file is missing.
    Missing,
    /// A file is there and could not be read just now.
    Unreadable(String),
    /// Signature, hash or version do not hold.
    Manifest(ManifestError),
}

/// Checks a version directory completely: the signature of its manifest, that the manifest is of
/// this very version, that it runs on `image`, and the checksum of the binary. Returns the manifest.
///
/// # Errors
/// [`Unusable`] with the reason.
pub fn verify_dir(
    layout: &Layout,
    version: &str,
    key: &[u8; 32],
    image: &str,
    platform: &str,
) -> Result<Manifest, Unusable> {
    let dir = layout.version_dir(version).ok_or(Unusable::Missing)?;
    verify_files(&dir, version, key, image, platform)
}

fn verify_files(
    dir: &Path,
    version: &str,
    key: &[u8; 32],
    image: &str,
    platform: &str,
) -> Result<Manifest, Unusable> {
    let read = |name: &str| {
        fs::read(dir.join(name)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Unusable::Missing,
            _ => Unusable::Unreadable(e.to_string()),
        })
    };
    let manifest = read(MANIFEST)?;
    let sig = String::from_utf8_lossy(&read(SIGNATURE)?).into_owned();
    let m = Manifest::open(&manifest, &sig, key).map_err(Unusable::Manifest)?;
    // A signed manifest of another version, put into this folder, is a replay.
    if crate::version::parse(&m.version) != crate::version::parse(version) {
        return Err(Unusable::Manifest(ManifestError::Malformed(
            "version differs from the folder".into(),
        )));
    }
    m.check_image(image).map_err(Unusable::Manifest)?;
    let asset = m.asset(platform).map_err(Unusable::Manifest)?;
    if asset.name.contains('/') || asset.name.contains('\\') || asset.name.starts_with('.') {
        return Err(Unusable::Manifest(ManifestError::Malformed(
            "file name".into(),
        )));
    }
    m.check_file(platform, &dir.join(BINARY))
        .map_err(|e| match e {
            ManifestError::Unreadable(why) => Unusable::Unreadable(why),
            e => Unusable::Manifest(e),
        })?;
    Ok(m)
}

/// Keeps a second copy of a version's files, so that one rotten byte does not cost the version.
///
/// # Errors
/// Any I/O error (no room); nothing half-made stays.
pub fn make_spare(layout: &Layout, version: &str) -> std::io::Result<()> {
    let Some(dir) = layout.version_dir(version) else {
        return Ok(());
    };
    let (spare, partial) = (dir.join(SPARE), dir.join(".spare.tmp"));
    if spare.exists() {
        return Ok(());
    }
    let _ = fs::remove_dir_all(&partial);
    let made = cut::room()
        .and_then(|()| fs::create_dir(&partial))
        .and_then(|()| {
            for f in [BINARY, MANIFEST, SIGNATURE] {
                fs::copy(dir.join(f), partial.join(f))?;
                fs::File::open(partial.join(f))?.sync_all()?;
                cut::step();
            }
            fs::rename(&partial, &spare)?;
            cut::step();
            Ok(())
        });
    if made.is_err() {
        let _ = fs::remove_dir_all(&partial);
    }
    made
}

/// Is the second copy of a version whole?
#[must_use]
pub fn spare_is_good(
    layout: &Layout,
    version: &str,
    key: &[u8; 32],
    image: &str,
    platform: &str,
) -> bool {
    layout
        .version_dir(version)
        .is_some_and(|d| verify_files(&d.join(SPARE), version, key, image, platform).is_ok())
}

/// Repairs a version from its second copy. False when that one does not verify either.
#[must_use]
pub fn repair(layout: &Layout, version: &str, key: &[u8; 32], image: &str, platform: &str) -> bool {
    let Some(dir) = layout.version_dir(version) else {
        return false;
    };
    let spare = dir.join(SPARE);
    if !spare_is_good(layout, version, key, image, platform) {
        return false;
    }
    let put = |f: &str| -> std::io::Result<()> {
        cut::room()?;
        let tmp = dir.join(format!(".{f}.tmp"));
        fs::copy(spare.join(f), &tmp)?;
        fs::File::open(&tmp)?.sync_all()?;
        cut::step();
        fs::rename(&tmp, dir.join(f))?;
        cut::step();
        Ok(())
    };
    [BINARY, MANIFEST, SIGNATURE]
        .into_iter()
        .all(|f| put(f).is_ok())
        && verify_files(&dir, version, key, image, platform).is_ok()
}

/// Verifies a finished download in its `.partial-<version>` directory and moves it into place with
/// one rename. Nothing becomes visible before everything holds.
///
/// # Errors
/// [`Unusable`] when the download does not verify; I/O trouble is `Missing`.
pub fn commit(
    layout: &Layout,
    version: &str,
    key: &[u8; 32],
    image: &str,
    platform: &str,
) -> Result<Manifest, Unusable> {
    let partial = layout.partial_dir(version).ok_or(Unusable::Missing)?;
    let dest = layout.version_dir(version).ok_or(Unusable::Missing)?;
    let m = verify_files(&partial, version, key, image, platform)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(partial.join(BINARY), fs::Permissions::from_mode(0o755))
            .map_err(|_| Unusable::Missing)?;
    }
    // Part of the folder before it becomes visible: no crash leaves an untried version without it.
    fs::write(partial.join(NEW), b"").map_err(|_| Unusable::Missing)?;
    for f in [BINARY, MANIFEST, SIGNATURE, NEW] {
        if let Ok(h) = fs::File::open(partial.join(f)) {
            let _ = h.sync_all();
        }
    }
    if let Ok(d) = fs::File::open(&partial) {
        let _ = d.sync_all();
    }
    if dest.exists() {
        let _ = fs::remove_dir_all(&dest);
    }
    fs::rename(&partial, &dest).map_err(|_| Unusable::Missing)?;
    if let Ok(d) = fs::File::open(&layout.root) {
        let _ = d.sync_all();
    }
    Ok(m)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use ed25519_dalek::{Signer, SigningKey};

    use super::*;
    use crate::manifest::{Asset, hex, platform, sha256_hex};

    pub(crate) fn key() -> (SigningKey, [u8; 32]) {
        let sk = SigningKey::from_bytes(&[3u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        (sk, pk)
    }

    /// Writes a release into `dir` (as a download would): returns nothing, panics on trouble.
    pub(crate) fn write_release(
        dir: &Path,
        sk: &SigningKey,
        version: &str,
        min_image: &str,
        binary: &[u8],
    ) {
        fs::create_dir_all(dir).expect("dir");
        let m = Manifest {
            schema: 1,
            product: crate::manifest::PRODUCT.into(),
            version: version.into(),
            min_image: min_image.into(),
            assets: BTreeMap::from([(
                platform().to_owned(),
                Asset {
                    name: BINARY.into(),
                    sha256: sha256_hex(binary),
                    size: binary.len() as u64,
                },
            )]),
        };
        let bytes = serde_json::to_vec(&m).expect("json");
        fs::write(dir.join(MANIFEST), &bytes).expect("manifest");
        fs::write(dir.join(SIGNATURE), hex(&sk.sign(&bytes).to_bytes())).expect("sig");
        fs::write(dir.join(BINARY), binary).expect("binary");
    }

    #[test]
    fn commit_moves_a_verified_download_into_place() {
        let tmp = tempfile::tempdir().expect("tmp");
        let layout = Layout::new(tmp.path());
        let (sk, pk) = key();
        write_release(
            &layout.partial_dir("0.2.0").expect("p"),
            &sk,
            "0.2.0",
            "0.1.0",
            b"bin",
        );
        assert!(commit(&layout, "0.2.0", &pk, "0.1.0", platform()).is_ok());
        assert_eq!(layout.versions(), vec!["0.2.0".to_owned()]);
        assert!(!layout.partial_dir("0.2.0").expect("p").exists());
        assert!(verify_dir(&layout, "0.2.0", &pk, "0.1.0", platform()).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(layout.version_dir("0.2.0").expect("d").join(BINARY))
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
    }

    #[test]
    fn a_bad_download_never_becomes_a_version() {
        let tmp = tempfile::tempdir().expect("tmp");
        let layout = Layout::new(tmp.path());
        let (sk, pk) = key();
        // Binary changed after the manifest was made.
        let p = layout.partial_dir("0.2.0").expect("p");
        write_release(&p, &sk, "0.2.0", "0.1.0", b"bin");
        fs::write(p.join(BINARY), b"evil").expect("w");
        assert_eq!(
            commit(&layout, "0.2.0", &pk, "0.1.0", platform()).err(),
            Some(Unusable::Manifest(ManifestError::BadHash))
        );
        // Signed by another key.
        let other = SigningKey::from_bytes(&[4u8; 32]);
        write_release(&p, &other, "0.2.0", "0.1.0", b"bin");
        assert_eq!(
            commit(&layout, "0.2.0", &pk, "0.1.0", platform()).err(),
            Some(Unusable::Manifest(ManifestError::BadSignature))
        );
        // Image too old.
        write_release(&p, &sk, "0.2.0", "0.5.0", b"bin");
        assert!(matches!(
            commit(&layout, "0.2.0", &pk, "0.1.0", platform()),
            Err(Unusable::Manifest(ManifestError::ImageTooOld { .. }))
        ));
        // A release of another version moved into this folder (replay).
        write_release(&p, &sk, "0.1.5", "0.1.0", b"bin");
        assert!(commit(&layout, "0.2.0", &pk, "0.1.0", platform()).is_err());
        assert!(layout.versions().is_empty());
    }

    #[test]
    fn state_round_trips_and_a_bad_version_is_not_good() {
        let tmp = tempfile::tempdir().expect("tmp");
        let layout = Layout::new(tmp.path());
        let mut s = State::default();
        s.mark_good("0.2.0");
        s.mark_bad("0.3.0", "crashed", 5);
        s.mark_bad("0.2.0", "not_ready", 6);
        s.save(&layout).expect("save");
        let back = State::load(&layout);
        assert_eq!(back, s);
        assert!(back.is_bad("0.2.0") && !back.is_good("0.2.0"));
        // Path tricks are no versions.
        assert!(layout.version_dir("../x").is_none());
    }
}
