//! Maps a path that Radarr or Sonarr report (their container's view, `/movies/Film (2020)/Film.mkv`)
//! to the folder inside a library root of the engine (`/media/Filme/Film (2020)`), so the
//! targeted scan runs at once instead of waiting for the file watcher.
//!
//! Suffix matching: leading parts of the reported path are stripped one by one and `<root>/<rest>`
//! is looked up. The deepest unique match wins; a tie between different folders is ambiguous and
//! maps nothing. A prefix that matched once is remembered (in memory) for later calls.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// What the mapper made of a reported path.
#[derive(Debug, PartialEq, Eq)]
pub enum Mapped {
    /// The folder inside a library root that holds the reported file or folder.
    Folder(PathBuf),
    /// Several different folders fit equally well: nothing is scanned.
    Ambiguous,
    /// Nothing fits, or the path was refused.
    None,
}

#[derive(Default)]
pub struct PathMapper {
    /// Reported prefix (`/movies`) -> library root it was matched to (`/media/Filme`).
    learned: Mutex<Vec<(PathBuf, PathBuf)>>,
}

/// The normal parts of an absolute path; `None` for anything else (relative, `..`, `.`,
/// a drive prefix, a NUL byte), so no part can climb out of a root.
fn parts(path: &Path) -> Option<Vec<std::ffi::OsString>> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return None;
    }
    // `Path::components` hides `.` segments; look at the raw text too.
    if path
        .to_string_lossy()
        .split('/')
        .any(|s| s == "." || s == "..")
    {
        return None;
    }
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(n) => out.push(n.to_os_string()),
            _ => return None,
        }
    }
    Some(out)
}

/// How many leading parts of `rest` exist below `root`, and the deepest existing folder
/// (a file's own folder). `None` when not even the first part exists or the result would
/// leave the root (symlink escape).
fn deepest(root: &Path, rest: &[std::ffi::OsString]) -> Option<(usize, PathBuf)> {
    let canon_root = root.canonicalize().ok()?;
    let mut cur = root.to_path_buf();
    let mut depth = 0;
    for part in rest {
        let next = cur.join(part);
        if !next.exists() {
            break;
        }
        cur = next;
        depth += 1;
    }
    if depth == 0 {
        return None;
    }
    // A file maps to the folder that holds it.
    if !cur.is_dir() {
        cur.pop();
        if cur == root {
            return None;
        }
    }
    let canon = cur.canonicalize().ok()?;
    (canon.starts_with(&canon_root) && canon != canon_root).then_some((depth, cur))
}

impl PathMapper {
    pub fn map(&self, reported: &Path, roots: &[PathBuf]) -> Mapped {
        let Some(all) = parts(reported) else {
            return Mapped::None;
        };
        // A prefix learned earlier maps directly.
        let learned = self
            .learned
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for (prefix, root) in &learned {
            if let Ok(rel) = reported.strip_prefix(prefix)
                && roots.contains(root)
                && let Some(rest) = parts(&Path::new("/").join(rel))
                && let Some((_, folder)) = deepest(root, &rest)
            {
                return Mapped::Folder(folder);
            }
        }
        let mut best: Option<usize> = None;
        let mut hits: Vec<(PathBuf, PathBuf, usize)> = Vec::new(); // folder, root, stripped parts
        for strip in 1..all.len() {
            for root in roots {
                if let Some((depth, folder)) = deepest(root, &all[strip..]) {
                    if best.is_none_or(|b| depth > b) {
                        best = Some(depth);
                        hits.clear();
                    }
                    if Some(depth) == best && !hits.iter().any(|h| h.0 == folder) {
                        hits.push((folder, root.clone(), strip));
                    }
                }
            }
        }
        match hits.len() {
            0 => Mapped::None,
            1 => {
                let (folder, root, strip) = hits.remove(0);
                let prefix: PathBuf =
                    std::iter::once(Component::RootDir.as_os_str().to_os_string())
                        .chain(all[..strip].iter().cloned())
                        .collect();
                let mut l = self.learned.lock().unwrap_or_else(|p| p.into_inner());
                if !l.iter().any(|(p, _)| *p == prefix) {
                    l.push((prefix, root));
                }
                Mapped::Folder(folder)
            }
            _ => Mapped::Ambiguous,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(root: &Path, list: &[&str]) {
        for d in list {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
    }

    #[test]
    fn a_container_path_maps_to_the_folder_in_the_root() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("media/Filme");
        dirs(&root, &["Film (2020)"]);
        std::fs::write(root.join("Film (2020)/Film.mkv"), b"x").unwrap();
        let m = PathMapper::default();
        let r = m.map(
            Path::new("/movies/Film (2020)/Film.mkv"),
            std::slice::from_ref(&root),
        );
        assert_eq!(r, Mapped::Folder(root.join("Film (2020)")));
        // A file that is not there yet maps to its title folder.
        let r = m.map(
            Path::new("/movies/Film (2020)/New.mkv"),
            std::slice::from_ref(&root),
        );
        assert_eq!(r, Mapped::Folder(root.join("Film (2020)")));
    }

    #[test]
    fn two_roots_with_the_same_rest_are_ambiguous() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        dirs(&a, &["Film (2020)"]);
        dirs(&b, &["Film (2020)"]);
        let m = PathMapper::default();
        let r = m.map(Path::new("/movies/Film (2020)/F.mkv"), &[a, b]);
        assert_eq!(r, Mapped::Ambiguous);
    }

    #[test]
    fn the_deeper_match_wins_over_a_shorter_one() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        dirs(&a, &["Show/Season 1"]);
        dirs(&b, &["Show"]);
        let m = PathMapper::default();
        let r = m.map(Path::new("/tv/Show/Season 1/E1.mkv"), &[a.clone(), b]);
        assert_eq!(r, Mapped::Folder(a.join("Show/Season 1")));
    }

    #[test]
    fn traversal_and_odd_paths_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        dirs(&root, &["Film"]);
        dirs(t.path(), &["secret"]);
        let m = PathMapper::default();
        let roots = [root];
        for p in [
            "/movies/../secret/x.mkv",
            "/movies/Film/../../secret",
            "movies/Film/x.mkv",
            "/movies/./Film/x.mkv",
            "/",
            "/Film",
        ] {
            assert_eq!(m.map(Path::new(p), &roots), Mapped::None, "{p}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_root_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        dirs(t.path(), &["lib", "outside/Film"]);
        std::os::unix::fs::symlink(t.path().join("outside"), root.join("Linked")).unwrap();
        let m = PathMapper::default();
        assert_eq!(
            m.map(Path::new("/movies/Linked/Film/x.mkv"), &[root]),
            Mapped::None
        );
    }

    #[test]
    fn a_learned_prefix_is_reused_for_new_titles() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Filme");
        dirs(&root, &["A (2020)"]);
        let m = PathMapper::default();
        let roots = [root.clone()];
        assert!(matches!(
            m.map(Path::new("/movies/A (2020)/a.mkv"), &roots),
            Mapped::Folder(_)
        ));
        // Another title; its rest also exists in a second root, which would be ambiguous
        // without the learned prefix.
        dirs(&root, &["B (2021)"]);
        let other = t.path().join("Other");
        dirs(&other, &["B (2021)"]);
        let both = [root.clone(), other];
        assert_eq!(
            m.map(Path::new("/movies/B (2021)/b.mkv"), &both),
            Mapped::Folder(root.join("B (2021)"))
        );
        // A different prefix is not learned.
        assert_eq!(
            m.map(Path::new("/other/B (2021)/b.mkv"), &both),
            Mapped::Ambiguous
        );
    }
}
