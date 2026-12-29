//! The engine deletes files of a title itself: only what neither Radarr nor Sonarr has, only where it may write, and only while
//! `OWN_WAY` is open. What may go is decided in `judge` like everything else; this is the only place that takes a file away.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use engine_domain::requests::LibraryFile;
use engine_domain::{EngineError, Id};
use rustix::fs::{Access, access};
use serde_json::json;

use super::disk::{self, OnDisk};
use super::judge::{Facts, Own, Place, judge};
use super::said::{Code, say};
use super::{Broke, Out, Refusal, Sight, Spot, Work};
use crate::service::Requests;

/// The name under which the engine speaks of itself.
pub(super) const ME: &str = "Swiftly Engine";

/// One file as it was read: everything of it has to be the same right before it goes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Mine {
    path: PathBuf,
    size: u64,
    mark: Option<disk::Mark>,
    ids: Vec<Id>,
    roots: Vec<PathBuf>,
}

/// The files that go with the parts of these ids, each with the parts it is of.
fn mine(
    f: &Facts,
    case: &super::Case,
    ids: &BTreeSet<&str>,
) -> Result<Vec<(Mine, Vec<usize>)>, Broke> {
    let all = case.parts.iter().enumerate();
    let chosen: BTreeSet<usize> = all
        .filter(|(_, p)| ids.contains(p.id.as_str()))
        .map(|(i, _)| i)
        .collect();
    for i in &chosen {
        if let Some(s) = case.parts.get(*i).and_then(|p| p.why.as_ref()) {
            return Err(Broke::all(s.clone()));
        }
    }
    let of = |(row, parts): (usize, Vec<usize>)| {
        let r = f.rows.get(row)?;
        let one = Mine {
            path: r.path.clone(),
            size: r.size,
            mark: f.marks.get(&r.path).copied(),
            ids: r.ids.clone(),
            roots: r.roots.clone(),
        };
        Some((one, parts))
    };
    let mut out: Vec<(Mine, Vec<usize>)> = case
        .going_loose(&chosen)
        .into_iter()
        .filter_map(of)
        .collect();
    out.sort();
    Ok(out)
}

/// Takes the file away if it still is the one that was read. `Ok(false)`: it is another one now.
fn take(m: &Mine) -> std::io::Result<bool> {
    // The name itself, not what a link points to.
    let now = std::fs::symlink_metadata(&m.path)?;
    let same = now.len() == m.size && m.mark.is_some() && disk::mark(&m.path) == m.mark;
    if !now.is_file() || !same {
        return Ok(false);
    }
    std::fs::remove_file(&m.path).map(|()| true)
}

impl Requests {
    /// Tests look at both positions; a server build has no such call.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_own_way(mut self, open: bool) -> Self {
        self.own_way = open;
        self
    }

    /// What only this way has to know. Reads only.
    pub(super) async fn own_facts(&self, f: &Facts) -> Out<Own> {
        let mut own = Own::default();
        if f.services.iter().any(|s| s.entry.is_some()) {
            return Ok(own);
        }
        for s in &f.services {
            let said = match self.key_of(&s.svc) {
                Ok(key) => match self.client(&s.svc, &key) {
                    Ok(api) => api.folders().await,
                    Err(e) => Err(e),
                },
                Err(_) => Err(crate::arr::ArrError::Unauthorized),
            };
            let folders = said.map(|l| {
                let last = |p: &String| {
                    p.trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                        .map(str::to_lowercase)
                };
                l.iter().filter_map(last).collect()
            });
            own.folders.push((s.svc.name.clone(), folders.ok()));
        }
        let of: Vec<_> = f.rows.iter().filter(|r| r.live && !r.extra).collect();
        let names: Vec<(String, u64)> = of
            .iter()
            .filter_map(|r| Some((r.path.file_name()?.to_str()?.to_owned(), r.size)))
            .collect();
        let dirs: BTreeSet<PathBuf> = of
            .iter()
            .filter_map(|r| r.path.parent())
            .map(Into::into)
            .collect();
        let (namesakes, locked) = self
            .blocking(move |s| {
                let namesakes = s.cleanup_repo()?.namesakes(&names)?;
                let shut = |d: &PathBuf| access(d, Access::WRITE_OK | Access::EXEC_OK).is_err();
                Ok::<_, EngineError>((namesakes, dirs.into_iter().filter(shut).collect()))
            })
            .await?;
        (own.namesakes, own.locked) = (namesakes, locked);
        Ok(own)
    }

    /// The chosen files no service has, one after the other, each only when the one before is gone from the disk.
    pub(super) async fn through_the_engine(
        &self,
        item: Id,
        w: &mut Work,
        sight: &Sight,
    ) -> Result<(), Broke> {
        let chosen: Vec<String> = w
            .of_chosen()
            .filter(|p| matches!(p.place, Place::Loose(_)))
            .map(|p| p.id.clone())
            .collect();
        let ids: BTreeSet<&str> = chosen.iter().map(String::as_str).collect();
        let list = mine(&w.facts, &w.case, &ids)?;
        if list.is_empty() {
            return Ok(());
        }
        for (_, parts) in &list {
            w.left += 1;
            for i in parts {
                if let Some(d) = w.done.get_mut(i) {
                    d.left += 1;
                }
            }
        }
        // Everything once more: the services may have got the title in between.
        let again = match self.gather(item, sight).await {
            Ok(f) => f,
            Err(Refusal::Said(s)) => return Err(Broke::all(*s)),
            Err(Refusal::Engine(e)) => {
                tracing::warn!(error = %e, "reading a title once more failed");
                return Err(Broke::all(say(Code::DeleteChanged, [])));
            }
        };
        let case = judge(&again).map_err(Broke::all)?;
        let files =
            |l: &[(Mine, Vec<usize>)]| l.iter().map(|(m, _)| m.clone()).collect::<Vec<Mine>>();
        if files(&mine(&again, &case, &ids)?) != files(&list) {
            return Err(Broke::all(say(Code::DeleteChanged, [])));
        }
        let all = case.parts.iter().enumerate();
        let of = all.filter(|(_, p)| ids.contains(p.id.as_str()));
        if let Some(s) = w.differs(&again, &case, &of.map(|(i, _)| i).collect()) {
            return Err(Broke::all(s));
        }
        for (m, parts) in list {
            let file = m
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let named = |code| Broke::here(say(code, [("file", json!(file))]));
            let of = LibraryFile {
                id: m
                    .ids
                    .first()
                    .copied()
                    .ok_or_else(|| named(Code::FileChanged))?,
                path: m.path.clone(),
                size: m.size,
                season: None,
                roots: m.roots.clone(),
            };
            let one = m.clone();
            let (spot, answer) = self
                .blocking(move |_| match Spot::of(&of) {
                    Some(spot) => (Some(spot), take(&one)),
                    None => (None, Ok(false)),
                })
                .await;
            let mut spot = spot.ok_or_else(|| named(Code::FileNotSeen))?;
            match answer {
                Ok(true) => {}
                Ok(false) => return Err(named(Code::FileChanged)),
                Err(e) => {
                    tracing::warn!(error = %e, "a file of a title could not be deleted");
                    return Err(named(Code::EngineRefused));
                }
            }
            w.told = Some(ME.to_owned());
            let mut gone = false;
            for wait in [0, 200, 1000, 3000] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                (spot, gone) = self
                    .blocking(move |_| {
                        let gone = spot.gone();
                        (spot, gone)
                    })
                    .await;
                if gone {
                    break;
                }
            }
            if !gone {
                let (path, roots) = (m.path.clone(), m.roots.clone());
                let now = self.blocking(move |_| disk::on_disk(&path, &roots)).await;
                return Err(named(match now {
                    OnDisk::Here(_) => Code::EngineRefused,
                    _ => Code::FileNotSeen,
                }));
            }
            w.went(&parts, m.size);
            w.gone.extend(&m.ids);
        }
        Ok(())
    }
}
