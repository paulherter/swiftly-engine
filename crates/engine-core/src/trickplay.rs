//! Trickplay sheets and media segments for clients (ZIELE 2a, 2b). Every read goes through
//! `visible_row`: a hidden item is NotFound (SEC-51). Only sets the job generated are served; the
//! file path is built from the file row id and an integer width, never from request text.

use std::path::PathBuf;
use std::sync::Arc;

use engine_domain::{EngineError, Id, MediaSegment, Result, SegmentRepo};
use engine_ffmpeg::trickplay::{self, Info};

use crate::{Core, Session};

/// A set found on disk for one file.
#[derive(Debug, Clone)]
pub struct TrickplaySet {
    pub file_id: Id,
    pub info: Info,
    pub(crate) dir: PathBuf,
}

impl TrickplaySet {
    /// The path of sheet `index`, `NotFound` outside `0..sheets`.
    pub fn sheet(&self, index: u32) -> Result<PathBuf> {
        let per = self.info.tile_width * self.info.tile_height;
        if per == 0 || index >= self.info.thumbnail_count.div_ceil(per) {
            return Err(EngineError::NotFound);
        }
        Ok(self.dir.join(format!("{index}.jpg")))
    }
}

impl Core {
    /// Where trickplay sets live (`<cache>/trickplay`'s parent). Call right after construction.
    pub fn with_trickplay_cache(mut self, cache: PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.trickplay_cache = Some(cache);
        }
        self
    }

    /// Media segments (intro, outro ...). Call right after construction.
    pub fn with_segments(mut self, repo: Arc<dyn SegmentRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.segments = Some(repo);
        }
        self
    }

    /// The finished set of `width` for the item's chosen file. `NotFound` for a hidden item, an
    /// item without a file, a width that was not generated or a set that is still being made.
    pub fn trickplay_set(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        width: u32,
    ) -> Result<TrickplaySet> {
        let cache = self
            .inner
            .trickplay_cache
            .as_ref()
            .ok_or(EngineError::NotFound)?;
        let (file, _) = self.resolve_file(s, item, media_source)?;
        let dir = trickplay::set_dir(cache, &file.id.to_string(), width);
        let info = trickplay::read_info(&dir).ok_or(EngineError::NotFound)?;
        Ok(TrickplaySet {
            file_id: file.id,
            info,
            dir,
        })
    }

    /// Marks the set as recently used (LRU eviction order).
    pub fn trickplay_touch(&self, set: &TrickplaySet) {
        trickplay::touch(&set.dir);
    }

    /// Sets of an item for the item DTO: `(file id, info)` of every source that has the default
    /// width. Empty when trickplay is off.
    pub fn trickplay_infos(&self, files: &[Id]) -> Vec<(Id, Info)> {
        let Some(cache) = &self.inner.trickplay_cache else {
            return Vec::new();
        };
        files
            .iter()
            .filter_map(|f| {
                let dir = trickplay::set_dir(cache, &f.to_string(), trickplay::DEFAULT_WIDTH);
                Some((*f, trickplay::read_info(&dir)?))
            })
            .collect()
    }

    /// Like [`Core::trickplay_infos`], for list routes: a file's answer is remembered for a
    /// minute (a set that finishes shows up within that time), so a long list costs no disk read
    /// per row once warm.
    pub fn trickplay_infos_listed(&self, files: &[Id]) -> Vec<(Id, Info)> {
        const TTL: std::time::Duration = std::time::Duration::from_secs(60);
        const MAX: usize = 20_000;
        let Some(cache) = &self.inner.trickplay_cache else {
            return Vec::new();
        };
        let now = std::time::Instant::now();
        // Hits come out under the lock; the files of the misses are read after it is let go, so
        // one slow disk read never holds every other list request.
        let mut answers: Vec<(Id, Option<Info>, bool)> = Vec::with_capacity(files.len());
        {
            let mut seen = self
                .inner
                .trickplay_seen
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if seen.len() > MAX {
                seen.clear();
            }
            for f in files {
                let hit = seen
                    .get(f)
                    .filter(|(at, _)| now.duration_since(*at) < TTL)
                    .map(|(_, i)| i.clone());
                match hit {
                    Some(i) => answers.push((*f, i, false)),
                    None => answers.push((*f, None, true)),
                }
            }
        }
        let mut fresh = Vec::new();
        for (f, info, miss) in &mut answers {
            if *miss {
                let dir = trickplay::set_dir(cache, &f.to_string(), trickplay::DEFAULT_WIDTH);
                *info = trickplay::read_info(&dir);
                fresh.push((*f, info.clone()));
            }
        }
        if !fresh.is_empty() {
            let mut seen = self
                .inner
                .trickplay_seen
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for (f, i) in fresh {
                seen.insert(f, (now, i));
            }
        }
        answers
            .into_iter()
            .filter_map(|(f, i, _)| Some((f, i?)))
            .collect()
    }

    /// Segments of an item, filtered by kind when `kinds` is not empty. They were found in the
    /// first file: of a film in parts only that one has them, and what looks like its end is not
    /// the end of the film.
    pub fn media_segments(
        &self,
        s: &Session,
        item: Id,
        kinds: &[engine_domain::SegmentKind],
    ) -> Result<Vec<MediaSegment>> {
        let row = self.visible_film(s, item)?;
        let parts = self.parts_of(&row)?;
        // Another id than the film's: one of its files, or one the film had before.
        if item != row.id
            && parts.first().is_some_and(|p| p.file_id != item)
            && !self.is_item(item, row.id)?
        {
            return Ok(Vec::new());
        }
        let Some(repo) = &self.inner.segments else {
            return Ok(Vec::new());
        };
        let mut v = repo.list(row.id)?;
        if !parts.is_empty() {
            v.retain(|m| m.kind != engine_domain::SegmentKind::Outro);
        }
        if !kinds.is_empty() {
            v.retain(|m| kinds.contains(&m.kind));
        }
        Ok(v)
    }
}
