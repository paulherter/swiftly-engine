//! Subtitles from an outside source (SUBS-1): what an item looks like to a subtitle search, and
//! where a downloaded file is saved so that it shows up as an external subtitle stream (the
//! sidecar finder in `subs.rs` picks it up, next to the media or in the subtitle folder).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_domain::{EngineError, Id, ItemKind, ItemRow, Provider, Result};

use crate::Core;
use crate::safefile::open_inside;
use crate::session::Session;

/// Most subtitles of one language and kind for one video.
const MAX_SAME_NAME: u32 = 20;

/// Where a downloaded subtitle file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubLocation {
    /// Beside the video file (`Movie.en.srt`), as Jellyfin does by default.
    NextToMedia,
    /// Below the engine's own subtitle folder; the media folders stay untouched.
    DataDir,
}

impl SubLocation {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "media" => Some(Self::NextToMedia),
            "data" => Some(Self::DataDir),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NextToMedia => "media",
            Self::DataDir => "data",
        }
    }
}

/// What a subtitle search needs to know about one item and its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTarget {
    pub item: Id,
    pub file_id: Id,
    pub episode: bool,
    /// The movie title, or the series title for an episode.
    pub title: String,
    pub year: Option<i32>,
    /// IMDb id of the movie, or of the series for an episode (digits and `tt` as stored).
    pub imdb: Option<String>,
    pub tmdb: Option<String>,
    pub season: Option<u32>,
    pub episode_no: Option<u32>,
    /// The video file where it really lies (inside a library root).
    pub path: PathBuf,
    /// File name of the video without its extension.
    pub stem: String,
}

fn provider_id(row: &ItemRow, p: Provider) -> Option<String> {
    row.provider_ids
        .iter()
        .find(|(k, v)| *k == p && !v.is_empty())
        .map(|(_, v)| v.clone())
}

/// A language tag that is safe inside a file name: two or three letters.
pub fn clean_language(l: &str) -> Option<String> {
    let l = l.trim().to_ascii_lowercase();
    ((2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase())).then_some(l)
}

impl Core {
    /// Keeps downloaded subtitles that are not next to the media below `dir`. Call right after
    /// construction.
    pub fn with_subtitle_dir(mut self, dir: PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.subtitle_dir = Some(dir);
        }
        self
    }

    /// Where saved subtitles live when they are kept away from the media; `None` = not set up.
    pub fn subtitle_dir(&self) -> Option<&Path> {
        self.inner.subtitle_dir.as_deref()
    }

    /// The root list with the subtitle folder added (so a file in it may be opened).
    pub(crate) fn with_sub_root(&self, roots: &[PathBuf]) -> Vec<PathBuf> {
        let mut r = roots.to_vec();
        if let Some(d) = &self.inner.subtitle_dir {
            r.push(d.clone());
        }
        r
    }

    /// The path a file's saved subtitles would have (`<subtitle dir>/<file id>/<name>`); the
    /// sidecar finder reads the folder beside it.
    pub(crate) fn extra_sub_video(&self, f: &engine_domain::FileRow) -> Option<PathBuf> {
        self.inner
            .subtitle_dir
            .as_ref()
            .map(|d| d.join(f.id.to_string()).join(&f.name))
    }

    /// The facts a subtitle search needs for `item` (its first or the chosen file). Only an
    /// administrator may ask.
    pub fn subtitle_target(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
    ) -> Result<SubtitleTarget> {
        if !s.is_admin() {
            return Err(EngineError::Forbidden);
        }
        let (file, library) = self.resolve_file(s, item, media_source)?;
        let row = self.visible_film(s, item)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        if dir.library != library {
            return Err(EngineError::NotFound);
        }
        let roots = self.r().libraries.get(library)?.roots;
        let opened = open_inside(&dir.path.join(&file.name), &roots, None)?;
        let stem = Path::new(&file.name)
            .file_stem()
            .and_then(|x| x.to_str())
            .unwrap_or(&file.name)
            .to_owned();
        let episode = row.kind == ItemKind::Episode;
        let (mut season, mut episode_no) = row
            .numbers
            .as_ref()
            .map_or((None, None), |n| (n.season, n.episode));
        // An episode asks with the ids and the title of its series.
        let mut head = row.clone();
        if episode {
            let mut at = row.parent_id;
            for _ in 0..3 {
                let Some(p) = at.and_then(|id| self.r().items.by_id(id).ok().flatten()) else {
                    break;
                };
                if p.kind == ItemKind::Season && season.is_none() {
                    season = p.numbers.as_ref().and_then(|n| n.season);
                }
                at = p.parent_id;
                if p.kind == ItemKind::Series {
                    head = p;
                    break;
                }
            }
        }
        if !episode {
            season = None;
            episode_no = None;
        }
        Ok(SubtitleTarget {
            item,
            file_id: file.id,
            episode,
            title: head.title.clone(),
            year: head.year,
            imdb: provider_id(&head, Provider::Imdb),
            tmdb: provider_id(&head, Provider::Tmdb),
            season,
            episode_no,
            path: opened.path,
            stem,
        })
    }

    /// Writes a downloaded subtitle as `<video name>.<language>[.sdh][.forced].srt` and returns
    /// where it went. The file is written whole and moved into place, so a reader never sees half.
    /// A file that is there already stays, whoever made it: the new one gets a number (`.en.2.srt`).
    /// Where nobody may write beside the film (a read-only mount), it goes to the engine's own folder.
    pub fn save_subtitle(
        &self,
        t: &SubtitleTarget,
        language: &str,
        hearing_impaired: bool,
        forced: bool,
        bytes: &[u8],
        location: SubLocation,
    ) -> Result<(PathBuf, SubLocation)> {
        let put = |to| self.put_subtitle(t, language, hearing_impaired, forced, bytes, to);
        match put(location) {
            Err(EngineError::Invalid { field, .. })
                if field == "location"
                    && location == SubLocation::NextToMedia
                    && self.inner.subtitle_dir.is_some() =>
            {
                Ok((put(SubLocation::DataDir)?, SubLocation::DataDir))
            }
            done => done.map(|path| (path, location)),
        }
    }

    fn put_subtitle(
        &self,
        t: &SubtitleTarget,
        language: &str,
        hearing_impaired: bool,
        forced: bool,
        bytes: &[u8],
        location: SubLocation,
    ) -> Result<PathBuf> {
        let kind = (hearing_impaired, forced);
        self.save_subtitle_as(t, language, kind, "srt", bytes, location)
    }

    /// [`Core::save_subtitle`] in any format the player reads. `kind`: for the hard of hearing, forced.
    pub fn save_subtitle_as(
        &self,
        t: &SubtitleTarget,
        language: &str,
        (hearing_impaired, forced): (bool, bool),
        ext: &str,
        bytes: &[u8],
        location: SubLocation,
    ) -> Result<PathBuf> {
        let lang = clean_language(language)
            .ok_or_else(|| EngineError::invalid("language", "use a two or three letter code"))?;
        if bytes.is_empty() || bytes.len() as u64 > engine_ffmpeg::subs::MAX_SUB_BYTES {
            return Err(EngineError::invalid(
                "subtitles",
                "the downloaded subtitle is empty or too large",
            ));
        }
        let mut name = format!("{}.{lang}", t.stem);
        if hearing_impaired {
            name.push_str(".sdh");
        }
        if forced {
            name.push_str(".forced");
        }
        let folder = match location {
            SubLocation::NextToMedia => t
                .path
                .parent()
                .map(Path::to_path_buf)
                .ok_or(EngineError::NotFound)?,
            SubLocation::DataDir => {
                let base = self.inner.subtitle_dir.as_ref().ok_or_else(|| {
                    EngineError::invalid("location", "the subtitle folder is not set up")
                })?;
                base.join(t.file_id.to_string())
            }
        };
        let fail = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
                EngineError::invalid(
                    "location",
                    "the folder is not writable; save the subtitles to the engine's own folder instead",
                )
            }
            _ if e.raw_os_error() == Some(28) => EngineError::DiskFull,
            _ => EngineError::Io(e.to_string()),
        };
        if location == SubLocation::DataDir {
            std::fs::create_dir_all(&folder).map_err(fail)?;
        }
        // From the look for a free name until the file stands there only one saves: two at the same
        // moment would take the same name.
        static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = SAVING.lock().unwrap_or_else(|p| p.into_inner());
        let mut free = None;
        for n in 1..=MAX_SAME_NAME {
            let full = folder.join(if n == 1 {
                format!("{name}.{ext}")
            } else {
                format!("{name}.{n}.{ext}")
            });
            if std::fs::symlink_metadata(&full).is_err() {
                free = Some(full);
                break;
            }
            // The same one again.
            if std::fs::read(&full).is_ok_and(|b| b == bytes) {
                return Ok(full);
            }
        }
        let full = free.ok_or_else(|| {
            EngineError::invalid(
                "subtitles",
                "there are too many subtitles in this language already",
            )
        })?;
        let tmp = folder.join(format!(".{name}.{ext}.part"));
        let mut f = std::fs::File::create(&tmp).map_err(fail)?;
        let written = f.write_all(bytes).and_then(|()| f.sync_all());
        drop(f);
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &full)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(fail(e));
        }
        Ok(full)
    }
}
