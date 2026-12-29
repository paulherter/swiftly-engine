//! Avatars: Jellyfin keeps them as files (`users/<name>/profile.<ext>` inside its config folder), the database only
//! holds the path. The admin gives a folder with COPIES of those files; they are copied into the
//! engine's avatar folder for every user that has none yet (created now or in an earlier run).

use std::io::Read;
use std::path::{Path, PathBuf};

use engine_auth::avatar::{AvatarStore, MAX_AVATAR};
use engine_domain::{Id, UserRepo};

use crate::Store;
use crate::plan::AvatarPlan;
use crate::report::Report;

/// Where to read the copies and where to put them.
pub struct AvatarOptions {
    pub images_dir: PathBuf,
    pub store: AvatarStore,
    /// Fetches pictures whose "path" is an `http(s)://` address (API readers); `None` = such
    /// pictures count as missing.
    pub urls: Option<crate::avatar_url::UrlAvatars>,
}

fn plain(c: &str) -> bool {
    !c.is_empty() && c != "." && c != ".." && !c.contains(['/', '\\', '\0'])
}

/// Where the copy of `jf_path` may lie below `dir`: by user id, or laid out like Jellyfin's folder.
fn candidates(dir: &Path, jf_id: Id, jf_path: &str) -> Vec<PathBuf> {
    let parts: Vec<&str> = jf_path
        .split(['/', '\\'])
        .filter(|c| !c.is_empty())
        .collect();
    let mut out = Vec::new();
    for ext in ["jpg", "jpeg", "png", "webp"] {
        out.push(dir.join(format!("{jf_id}.{ext}")));
    }
    if let Some(file) = parts.last().filter(|c| plain(c)) {
        out.push(dir.join(jf_id.to_string()).join(file));
        if parts.len() >= 2 && plain(parts[parts.len() - 2]) {
            out.push(dir.join(parts[parts.len() - 2]).join(file));
        }
    }
    if parts.iter().all(|c| plain(c)) && !parts.is_empty() {
        out.push(parts.iter().fold(dir.to_path_buf(), |p, c| p.join(c)));
    }
    out
}

/// The bytes of the first candidate that is a regular file inside `dir` and small enough.
fn read_candidate(dir: &Path, cands: &[PathBuf]) -> Option<Vec<u8>> {
    let root = std::fs::canonicalize(dir).ok()?;
    for c in cands {
        let Ok(real) = std::fs::canonicalize(c) else {
            continue;
        };
        if !real.starts_with(&root) || !real.is_file() {
            continue;
        }
        let Ok(f) = std::fs::File::open(&real) else {
            continue;
        };
        let mut buf = Vec::new();
        if f.take(MAX_AVATAR as u64 + 1).read_to_end(&mut buf).is_ok()
            && engine_auth::avatar::sniff(&buf).is_some()
            && buf.len() <= MAX_AVATAR
        {
            return Some(buf);
        }
    }
    None
}

/// Copies avatars after the main import (so users created by it exist). A dry run writes nothing.
pub fn run(
    store: &Store,
    list: &[AvatarPlan],
    opts: Option<&AvatarOptions>,
    dry: bool,
    rep: &mut Report,
) {
    let Some(o) = opts else {
        if rep.users.with_avatar_in_db > 0 {
            rep.notes.push(
                "Avatars are files in the Jellyfin config folder: give imagesDir (a folder with copies of them) to import them."
                    .into(),
            );
        }
        return;
    };
    for a in list {
        let path = a.path.as_str();
        // On a dry run a user that is only planned has no engine row: it has no avatar either.
        let user = match a.existing {
            Some(id) => UserRepo::get(store, id),
            None => UserRepo::by_name(store, &a.name),
        };
        let user = user.ok().flatten();
        if let Some(u) = &user
            && o.store.has(u.id)
        {
            continue;
        }
        let found = if path.starts_with("http://") || path.starts_with("https://") {
            o.urls.as_ref().and_then(|u| u.fetch(path).ok())
        } else {
            read_candidate(&o.images_dir, &candidates(&o.images_dir, a.source, path))
        };
        let Some(bytes) = found else {
            rep.users.avatars_missing += 1;
            continue;
        };
        if dry {
            rep.users.avatars_copied += 1;
        } else if let Some(u) = user
            && o.store.put(u.id, &bytes).is_ok()
        {
            rep.users.avatars_copied += 1;
        } else {
            rep.users.avatars_missing += 1;
        }
    }
    if rep.users.avatars_missing > 0 {
        rep.notes.push(format!(
            "{} avatar file(s) were not found in imagesDir, could not be fetched, or are not usable pictures.",
            rep.users.avatars_missing
        ));
    }
}
