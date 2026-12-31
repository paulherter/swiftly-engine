//! Pictures the scanner made from media files (covers inside songs, stills of films, episodes and
//! extras, previews of HEIC photos) come back when the cache was emptied and the database kept.

use std::path::{Path, PathBuf};

use engine_domain::{Event, FileKind, FileRow, ImageRow};

use crate::{Scanner, now_ms, pipeline, walk};

/// Media files read for lost pictures in one go.
const BATCH: usize = 200;

impl Scanner {
    /// Makes up to [`BATCH`] lost pictures again; true while more are waiting. Each is tried once
    /// per start, one whose media file is away (share not mounted) again after the next scan.
    pub fn restore_pictures(&self) -> bool {
        let Some(lost) = self.lost.as_ref().filter(|_| self.thumbs.is_some()) else {
            return false;
        };
        let (mut read, mut made, mut more) = (0, Vec::new(), false);
        loop {
            if read >= BATCH || self.cancel.load(std::sync::atomic::Ordering::SeqCst) {
                more = read >= BATCH;
                break;
            }
            let row = match lost.next(self.repos.images.as_ref(), now_ms()) {
                Ok(Some(r)) => r,
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "lost pictures can not be listed");
                    break;
                }
            };
            let Some((file, path)) = self.media_of(&row) else {
                lost.park(row);
                continue;
            };
            read += 1;
            if self.remake(&row, &file, &path) {
                made.push(row.owner_id);
            } else {
                tracing::debug!(path = %row.path, "a lost picture could not be made again");
            }
        }
        if read > 0 {
            tracing::info!(read, made = made.len(), "lost pictures made again");
        }
        if !made.is_empty() {
            self.events.emit(Event::LibraryChanged {
                added: Vec::new(),
                removed: Vec::new(),
                updated: made,
            });
        }
        more
    }

    /// The media file a picture was made from and its path inside a library root.
    fn media_of(&self, row: &ImageRow) -> Option<(FileRow, PathBuf)> {
        let item = self.repos.items.by_id(row.owner_id).ok()??;
        let here = |f: &&FileRow| f.missing_since.is_none();
        let stem = Path::new(&row.path).file_stem()?.to_string_lossy();
        // A still is named after its file; a cover or a photo belongs to the item's only file.
        let file = item
            .files
            .iter()
            .filter(here)
            .find(|f| f.id.to_string() == stem)
            .or_else(|| item.files.iter().find(here))?
            .clone();
        let dir = self.repos.dirs.get(file.dir_id).ok()??;
        let roots = self.repos.libraries.get(item.library_id).ok()?.roots;
        let path = std::fs::canonicalize(dir.path.join(&file.name)).ok()?;
        roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .any(|r| path.starts_with(r))
            .then_some((file, path))
    }

    fn remake(&self, row: &ImageRow, file: &FileRow, path: &Path) -> bool {
        // The tag the scanner gives a picture of this file. Not from the database: the file may have
        // been replaced since the last scan.
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        let tag = format!("{}-{}", meta.len(), walk::mtime_ns(&meta));
        let made = if row.source == "local" {
            pipeline::heif_preview(self, path, row.owner_id)
        } else if file.kind == FileKind::Audio {
            pipeline::make_cover(self, path)
        } else {
            let info = self.repos.files.media_info(file.id).ok().flatten();
            pipeline::make_still(self, file, path, info.and_then(|i| i.duration_ms))
        };
        let Some(made) = made else { return false };
        // The same place as before, unless another ffmpeg wrote the picture a little differently. The
        // tag is another one when the file was replaced: browsers keep the old picture under the old.
        let made = made.to_string_lossy();
        (made == row.path && tag == row.tag)
            || self
                .repos
                .images
                .set(ImageRow {
                    path: made.into_owned(),
                    tag,
                    ..row.clone()
                })
                .is_ok()
    }
}
