//! Music somebody asked to be deleted (`service/delete_asks.rs`): which of its files go, and, after an administrator confirmed
//! exactly that list, their delete.
//!
//! Only files Lidarr has are deleted, by Lidarr itself: its album is switched off first, so that it fetches none of them again. A
//! file it does not have stays: the engine deletes no music by itself while `engine_core::advanced::DELETE_FILES_RELEASED` is off.
//! When anything is unclear the file stays: Lidarr's file has to be proven to be the one of the library, as for films
//! (`service/title_delete/place.rs`), and it has to be the very file that was shown until the moment it goes.
//!
//! Lidarr deletes more than it says: what it keeps as belonging to a song (lyrics and other files of the same name, its
//! `ExtraFileService`) goes with it. The list names what of that lies there.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use engine_domain::delete_asks::MusicTitle;
use engine_domain::in_use::is_in_use;
use engine_domain::{EngineError, Id, Result};
use serde::Serialize;

use super::MusicRequests;
use super::lidarr::below;
use crate::arr::ArrError;
use crate::lidarr::{AlbumFile, LidarrApi};
use crate::service::DELETE_CHANGED;
use crate::service::title_delete::place::{ask_lidarr, proven_song};

/// One file of it as the administrator sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MusicFileView {
    /// Below the folder of the library.
    pub path: String,
    pub bytes: u64,
    /// Lidarr deletes it.
    pub goes: bool,
    /// Why it stays: `no_service` (Lidarr does not have it, or nobody can prove that it is this one), `shared` (other songs
    /// are in the same file), `in_use` (somebody loads or hears it right now) or `unreadable` (its folder can not be read, so
    /// nobody knows what would go with it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<&'static str>,
    /// Names of files next to it that Lidarr deletes with it, such as its lyrics.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MusicDeletePlan {
    /// Of this very list; the yes carries it.
    pub fingerprint: String,
    pub files: Vec<MusicFileView>,
    /// More files belong to it that the one who looks may not see. They stay.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

/// A file as it lies on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OnDisk {
    bytes: u64,
    place: (u64, u64),
    written: (i64, i64),
    changed: (i64, i64),
}

impl OnDisk {
    /// `None`: it is not there, or only a link.
    fn of(path: &Path) -> Option<Self> {
        let m = std::fs::symlink_metadata(path).ok()?;
        m.is_file().then(|| Self {
            bytes: m.len(),
            place: (m.dev(), m.ino()),
            written: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

/// The files next to a song with its name and another ending. `None`: the folder can not be read.
pub(super) fn beside(song: &Path) -> Option<Vec<String>> {
    let small = |t: &std::ffi::OsStr| t.to_string_lossy().to_lowercase();
    let (stem, name) = (small(song.file_stem()?), small(song.file_name()?));
    let mut out = Vec::new();
    for f in std::fs::read_dir(song.parent()?).ok()? {
        let f = f.ok()?.file_name();
        let is = small(&f);
        if is != name && is.strip_prefix(&stem).is_some_and(|r| r.starts_with('.')) {
            out.push(f.to_string_lossy().into_owned());
        }
    }
    out.sort();
    Some(out)
}

/// A file Lidarr has: its album, its number and its path there.
struct There {
    file: Id,
    at: std::path::PathBuf,
    album: i64,
    number: i64,
    path: String,
    /// As it was shown.
    disk: OnDisk,
}

struct Plan {
    view: MusicDeletePlan,
    go: Vec<There>,
}

fn silent(e: &ArrError) -> EngineError {
    tracing::warn!(error = %e, "Lidarr did not answer about files to delete");
    EngineError::External {
        provider: "lidarr".into(),
    }
}

impl MusicRequests {
    /// Which files of it would go.
    pub async fn delete_plan(&self, t: &MusicTitle) -> Result<MusicDeletePlan> {
        Ok(self.plan_delete(t).await?.0.view)
    }

    async fn plan_delete(&self, t: &MusicTitle) -> Result<(Plan, Option<Box<dyn LidarrApi>>)> {
        let wired = self.lidarr.as_ref().zip(
            self.lidarr
                .as_ref()
                .and_then(|w| self.live_config(w).ok())
                .map(|(cfg, _)| cfg),
        );
        let mut there: BTreeMap<Id, There> = BTreeMap::new();
        let mut client = None;
        if let Some((w, cfg)) = wired {
            let (_, api) = self.lidarr_open().ok_or_else(|| EngineError::External {
                provider: "lidarr".into(),
            })?;
            let groups: BTreeSet<&str> =
                t.files.iter().filter_map(|f| f.group.as_deref()).collect();
            for group in groups {
                let (album, _) = match api.numbers(group, false).await {
                    Ok(Some(n)) => n,
                    Ok(None) | Err(ArrError::NotFound) => continue,
                    Err(e) => return Err(silent(&e)),
                };
                let now = api.album_now(album).await.map_err(|e| silent(&e))?;
                if !now.mbid.eq_ignore_ascii_case(group) {
                    continue;
                }
                let ours = |f: &AlbumFile| {
                    t.files
                        .iter()
                        .any(|x| x.path.ends_with(below(&cfg.root_folder, &f.path)))
                };
                let paths = now.files.iter().filter(|f| ours(f));
                let paths = paths.map(|f| f.path.as_str()).collect();
                let seen = ask_lidarr(&*api, &paths).await.map_err(|e| silent(&e))?;
                for f in &now.files {
                    let tail = below(&cfg.root_folder, &f.path);
                    // One file of the library and no other ends like this.
                    let Some([one]) = w
                        .avail
                        .files_ending(&[tail])?
                        .as_deref()
                        .map(<[_]>::to_vec)
                        .and_then(|l| <[_; 1]>::try_from(l).ok())
                    else {
                        continue;
                    };
                    let Some(disk) = OnDisk::of(&one) else {
                        continue;
                    };
                    if let Some(x) = t.files.iter().find(|x| x.path == one)
                        && proven_song(&seen, (&f.path, f.size), now.artist, &one, &x.roots)
                    {
                        there.insert(
                            x.file,
                            There {
                                file: x.file,
                                at: one,
                                album,
                                number: f.id,
                                path: f.path.clone(),
                                disk,
                            },
                        );
                    }
                }
            }
            client = Some(api);
        }
        let roots: Vec<_> = self
            .c
            .libraries
            .list()?
            .into_iter()
            .flat_map(|l| l.roots)
            .collect();
        let mut seal = blake3::Hasher::new();
        let (mut files, mut go) = (Vec::new(), Vec::new());
        for f in &t.files {
            let found = there.remove(&f.file);
            let lies = beside(&f.path);
            let why = match &found {
                _ if f.shared => Some("shared"),
                None => Some("no_service"),
                Some(_) if lies.is_none() => Some("unreadable"),
                Some(_) if is_in_use(&f.path) => Some("in_use"),
                Some(_) => None,
            };
            let root = roots.iter().find(|r| f.path.starts_with(r));
            let shown = root.and_then(|r| f.path.strip_prefix(r).ok());
            let disk = OnDisk::of(&f.path);
            let bytes = disk.as_ref().map_or(f.size, |d| d.bytes);
            let with = match why {
                None => lies.unwrap_or_default(),
                Some(_) => Vec::new(),
            };
            seal.update(format!("{} {disk:?} {why:?} {with:?}\n", f.path.display()).as_bytes());
            files.push(MusicFileView {
                path: shown.unwrap_or(&f.path).to_string_lossy().into_owned(),
                bytes,
                goes: why.is_none(),
                why,
                with,
            });
            if let Some(x) = found.filter(|_| why.is_none()) {
                seal.update(format!("{} {}\n", x.album, x.number).as_bytes());
                go.push(x);
            }
        }
        seal.update(&[u8::from(t.more)]);
        let view = MusicDeletePlan {
            fingerprint: seal.finalize().to_hex().to_string(),
            files,
            more: t.more,
        };
        Ok((Plan { view, go }, client))
    }

    /// Deletes what the administrator saw in the list with this fingerprint, and answers which files are gone.
    pub async fn delete_music(&self, t: &MusicTitle, seen: &str) -> Result<Vec<Id>> {
        let (plan, api) = self.plan_delete(t).await?;
        if plan.view.fingerprint != seen {
            return Err(EngineError::Conflict {
                code: DELETE_CHANGED,
                message: "Seit der Vorschau hat sich etwas geändert. Sieh sie dir noch mal an."
                    .into(),
            });
        }
        let Some(api) = api.filter(|_| !plan.go.is_empty()) else {
            return Err(EngineError::invalid(
                "files",
                "none of them can be deleted here",
            ));
        };
        let albums: BTreeSet<i64> = plan.go.iter().map(|x| x.album).collect();
        // First all of them, and only then a file: what is still watched would come back.
        for album in albums {
            if !api.unwatch(album).await.map_err(|e| silent(&e))? {
                return Err(EngineError::External {
                    provider: "lidarr".into(),
                });
            }
        }
        let mut gone = Vec::new();
        for x in &plan.go {
            // A replaced file is not the one that was shown, neither here nor there.
            let there = api.album_now(x.album).await.map_err(|e| silent(&e));
            let same = there.is_ok_and(|a| {
                let mut l = a.files.iter().filter(|f| f.id == x.number);
                l.any(|f| f.path == x.path && f.size == x.disk.bytes)
            });
            if !same || is_in_use(&x.at) || OnDisk::of(&x.at).as_ref() != Some(&x.disk) {
                tracing::info!(
                    file = x.number,
                    "a file to delete changed or is in use, it stays"
                );
                continue;
            }
            match api.drop_file(x.album, x.number, &x.path).await {
                // Seen on the disk: a file that is still there is not gone, whatever Lidarr says.
                Ok(true) if !x.at.exists() => gone.push(x.file),
                Ok(_) => tracing::warn!(file = x.number, "a file to delete is still there"),
                Err(e) => tracing::warn!(error = %e, "Lidarr did not delete a file"),
            }
        }
        Ok(gone)
    }
}
