//! Library roots: absolute, normalised, never overlapping (inside one library). Pure path
//! logic on path COMPONENTS, so `/media/disk1` and `/media/disk10` are different roots.

use std::path::{Component, Path, PathBuf};

use crate::error::{EngineError, Result};

/// Removes a trailing `/` and `.` parts; rejects relative paths and `..`.
pub fn normalize_root(root: &Path) -> Result<PathBuf> {
    if !root.is_absolute() {
        return Err(EngineError::invalid(
            "roots",
            format!("{} is not an absolute path", root.display()),
        ));
    }
    let mut out = PathBuf::new();
    for component in root.components() {
        match component {
            Component::ParentDir => {
                return Err(EngineError::invalid(
                    "roots",
                    format!("{} contains ..", root.display()),
                ));
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

/// Normalises all roots and checks that none lies inside another or appears twice. Called by
/// `LibraryRepo::create` and `update_roots`; the error text is for the dashboard.
pub fn validate_roots(roots: &[PathBuf]) -> Result<Vec<PathBuf>> {
    if roots.is_empty() {
        return Err(EngineError::invalid(
            "roots",
            "a library needs at least one folder",
        ));
    }
    let normal: Vec<PathBuf> = roots
        .iter()
        .map(|r| normalize_root(r))
        .collect::<Result<_>>()?;
    for (i, a) in normal.iter().enumerate() {
        for b in normal.iter().skip(i + 1) {
            if a == b {
                return Err(EngineError::invalid(
                    "roots",
                    format!("{} is listed twice", a.display()),
                ));
            }
            if a.starts_with(b) || b.starts_with(a) {
                return Err(EngineError::invalid(
                    "roots",
                    format!(
                        "{} and {} overlap: one folder lies inside the other",
                        a.display(),
                        b.display()
                    ),
                ));
            }
        }
    }
    Ok(normal)
}

/// `path` with the prefix `old_root` replaced by `new_root`; `None` when `path` is not at or
/// under `old_root` (component-wise, so `/media/disk10/x` is not under `/media/disk1`).
pub fn rewrite_prefix(path: &Path, old_root: &Path, new_root: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old_root).ok()?;
    Some(new_root.join(rest))
}

/// One entry of an explicit root change (`LibraryRepo::change_roots`). The list describes the
/// library's roots AFTER the change, in the new order: `old: Some(x)` keeps or renames the
/// existing root `x` (dirs under it get the new prefix), `old: None` adds a root. An existing
/// root that no entry names as `old` is removed (its dirs are marked missing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootChange {
    pub old: Option<PathBuf>,
    pub new: PathBuf,
}

/// The full path of a file: `dir.path` + `/` + `file.name`.
pub fn file_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn disk1_and_disk10_do_not_overlap() {
        let ok = validate_roots(&[p("/media/disk1"), p("/media/disk10")]).unwrap();
        assert_eq!(ok.len(), 2);
    }

    #[test]
    fn nested_and_duplicate_roots_are_rejected() {
        assert!(validate_roots(&[p("/media/a"), p("/media/a/b")]).is_err());
        assert!(validate_roots(&[p("/media/a/b"), p("/media/a")]).is_err());
        assert!(validate_roots(&[p("/media/a"), p("/media/a/")]).is_err());
        assert!(validate_roots(&[]).is_err());
    }

    #[test]
    fn relative_and_dotdot_roots_are_rejected() {
        assert!(validate_roots(&[p("media")]).is_err());
        assert!(validate_roots(&[p("/media/../etc")]).is_err());
        assert_eq!(normalize_root(&p("/media/./a/")).unwrap(), p("/media/a"));
    }

    #[test]
    fn prefix_rewrite_is_component_wise() {
        let old = p("/media/disk1");
        let new = p("/mnt/d1");
        assert_eq!(
            rewrite_prefix(&p("/media/disk1/Filme/X"), &old, &new),
            Some(p("/mnt/d1/Filme/X"))
        );
        assert_eq!(
            rewrite_prefix(&p("/media/disk1"), &old, &new),
            Some(p("/mnt/d1"))
        );
        assert_eq!(rewrite_prefix(&p("/media/disk10/Filme"), &old, &new), None);
    }
}
