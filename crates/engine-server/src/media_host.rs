//! Which folders of this host may be media folders: one answer for the wizard and the import.
//!
//! A named folder is resolved first (`resolve`): absolute, no `..`, not a symlink itself, and after
//! symlinks are followed it must lie inside an allowed root and pass the same system-folder check as
//! `SWIFTLY_LIBRARIES` (`detect::check_root`). So `/`, `/etc`, a symlink to `/` or a link inside the
//! media folder that points out are all refused (SEC-25, ZC-07).

use std::path::{Component, Path, PathBuf};

use engine_domain::{EngineError, Result};

use crate::detect;

#[derive(Clone)]
pub struct MediaHost {
    media_dir: PathBuf,
    /// Where the conventional mounts live (`/` on a real host; a temp dir in tests).
    base: PathBuf,
    config_dir: PathBuf,
    cache_dir: PathBuf,
    /// `SWIFTLY_LIBRARIES` names the libraries: none of them is boot's own guess.
    pub(crate) named_libraries: bool,
}

fn invalid(field: &'static str, msg: &str) -> EngineError {
    EngineError::invalid(field, msg)
}

impl MediaHost {
    pub fn new(cfg: &crate::Config) -> Self {
        MediaHost::with_base(cfg, PathBuf::from("/"))
    }

    pub fn with_base(cfg: &crate::Config, base: PathBuf) -> Self {
        MediaHost {
            media_dir: cfg.media_dir.clone(),
            base,
            config_dir: cfg.config_dir.clone(),
            cache_dir: cfg.cache_dir.clone(),
            named_libraries: cfg.libraries.is_some(),
        }
    }

    /// `(root, holds_libraries_inside)`: `movies`, `tv`, `music` are libraries themselves, the
    /// others (`media*`, `data`, `mnt/*`, the configured media dir) hold one library per folder.
    pub(crate) fn roots(&self) -> Vec<(PathBuf, bool)> {
        let mut out: Vec<(PathBuf, bool)> = Vec::new();
        let mut add = |p: PathBuf, container: bool| {
            if let Ok(real) = std::fs::canonicalize(&p)
                && real.is_dir()
                && real != Path::new("/")
                && !out.iter().any(|(r, _)| *r == real)
            {
                out.push((real, container));
            }
        };
        add(self.media_dir.clone(), true);
        if let Ok(rd) = std::fs::read_dir(&self.base) {
            let mut names: Vec<(String, PathBuf)> = rd
                .flatten()
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .collect();
            names.sort();
            for (n, p) in names {
                if n.starts_with("media") || n == "data" {
                    add(p, true);
                } else if matches!(n.as_str(), "movies" | "tv" | "music") {
                    add(p, false);
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(self.base.join("mnt")) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for p in dirs {
                add(p, true);
            }
        }
        out
    }

    /// The folder the client named, resolved and checked (see the module doc).
    pub(crate) fn resolve(&self, p: &Path) -> Result<PathBuf> {
        if !p.is_absolute() {
            return Err(invalid("path", "give the absolute path of a folder"));
        }
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(invalid("path", "no .. in a folder path"));
        }
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(invalid(
                "path",
                "a link can not be a media folder: use the real folder",
            ));
        }
        let real =
            std::fs::canonicalize(p).map_err(|_| invalid("path", "this folder does not exist"))?;
        let refuse = || {
            invalid(
                "path",
                "this is a system folder or lies outside your media folders",
            )
        };
        detect::check_root(&real, &[&self.config_dir, &self.cache_dir]).map_err(|_| refuse())?;
        if !self.roots().iter().any(|(r, _)| real.starts_with(r)) {
            return Err(refuse());
        }
        if !real.is_dir() {
            return Err(invalid("path", "this is not a folder"));
        }
        Ok(real)
    }
}

impl engine_import::MediaFolders for MediaHost {
    fn resolve(&self, p: &Path) -> Option<PathBuf> {
        MediaHost::resolve(self, p).ok()
    }

    fn roots(&self) -> Vec<PathBuf> {
        MediaHost::roots(self).into_iter().map(|(p, _)| p).collect()
    }

    fn containers(&self) -> Vec<PathBuf> {
        let all = MediaHost::roots(self).into_iter();
        all.filter(|(_, holds)| *holds).map(|(p, _)| p).collect()
    }
}
