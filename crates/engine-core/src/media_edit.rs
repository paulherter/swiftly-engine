//! Pictures and NFO files an administrator changes by hand (Jellyfin: `ImageController` upload
//! and delete, library option "Save metadata to NFO"). Uploaded bytes are size-capped and judged
//! by their magic bytes; the file name is built here from ids, never from the client; files live
//! only in the engine's own image folder. An NFO is written only for a library that opted in, and
//! only next to its media file inside that library's roots.

use std::path::{Path, PathBuf};

use std::sync::atomic::{AtomicU64, Ordering};

use engine_domain::{
    EngineError, Id, ImageOwner, ImageRow, ItemKind, ItemRow, LibraryOptions, Result,
};

use crate::nfo_write::{NfoInput, render_nfo, root_name};

use crate::{Core, Session};

/// Largest accepted upload (after base64 decoding).
pub const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
static PART: AtomicU64 = AtomicU64::new(0);

/// Most pictures of one kind an item may have (backdrop index).
const MAX_INDEX: u32 = 99;

/// The stored kind and the older names rows may still carry.
fn kind_names(kind: &str) -> Option<(&'static str, &'static [&'static str])> {
    match kind.to_ascii_lowercase().as_str() {
        "primary" | "poster" => Some(("primary", &["primary", "poster"])),
        "backdrop" | "fanart" => Some(("backdrop", &["backdrop", "fanart"])),
        "logo" | "clearlogo" => Some(("logo", &["logo", "clearlogo"])),
        "art" | "clearart" => Some(("art", &["art", "clearart"])),
        "thumb" => Some(("thumb", &["thumb"])),
        "banner" => Some(("banner", &["banner"])),
        "disc" => Some(("disc", &["disc"])),
        _ => None,
    }
}

/// What a library sheet changes; `None` leaves a value as it is. An empty language or country
/// clears it (the server's own is used again).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryOptionsPatch {
    pub language: Option<String>,
    pub country: Option<String>,
    pub nfo_read: Option<bool>,
    pub nfo_write: Option<bool>,
    pub chapter_images: Option<bool>,
    pub trickplay: Option<bool>,
    pub intro_detection: Option<bool>,
    pub watch: Option<bool>,
}

/// `de` or `de-DE` (two or three letters, optional region).
fn valid_language(v: &str) -> bool {
    let (l, r) = v.split_once('-').map_or((v, None), |(l, r)| (l, Some(r)));
    (2..=3).contains(&l.len())
        && l.bytes().all(|b| b.is_ascii_lowercase())
        && r.is_none_or(|r| r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase()))
}

/// `DE`.
fn valid_country(v: &str) -> bool {
    v.len() == 2 && v.bytes().all(|b| b.is_ascii_uppercase())
}

fn clean_code(field: &str, v: &str, ok: fn(&str) -> bool) -> Result<Option<String>> {
    let v = v.trim();
    if v.is_empty() {
        return Ok(None);
    }
    if !ok(v) {
        return Err(EngineError::invalid(
            field,
            "not a language or country code",
        ));
    }
    Ok(Some(v.to_owned()))
}

fn setting_key(lib: Id) -> String {
    format!("library.{lib}.save_nfo")
}

impl Core {
    /// Where uploaded pictures are kept (inside an allowed image dir). Call right after construction.
    pub fn with_upload_dir(mut self, dir: PathBuf) -> Self {
        if let Some(inner) = std::sync::Arc::get_mut(&mut self.inner) {
            inner.upload_dir = Some(dir);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    /// Makes `bytes` (an image file) the picture of `kind` at `index` of an item, locked against
    /// refreshes (source `user`). Administrators only.
    pub fn upload_item_image(
        &self,
        s: &Session,
        id: Id,
        kind: &str,
        index: Option<u32>,
        bytes: &[u8],
    ) -> Result<()> {
        Self::collection_admin(s)?;
        self.visible_row(s, id)?;
        let (stored, names) =
            kind_names(kind).ok_or_else(|| EngineError::invalid("type", "not an image type"))?;
        if index.is_some_and(|i| i > MAX_INDEX) {
            return Err(EngineError::invalid("index", "at most 99"));
        }
        if bytes.is_empty() || bytes.len() > MAX_UPLOAD_BYTES {
            return Err(EngineError::invalid("body", "empty or larger than 20 MB"));
        }
        let ext = engine_images::upload_ext(bytes)
            .ok_or_else(|| EngineError::invalid("body", "not a JPEG, PNG, GIF or WebP picture"))?;
        let dir = self
            .inner
            .upload_dir
            .clone()
            .ok_or_else(|| EngineError::invalid("body", "pictures can not be stored here"))?;
        let io = |e: std::io::Error| EngineError::Io(e.to_string());
        std::fs::create_dir_all(&dir).map_err(io)?;
        let digest = blake3::hash(bytes).to_hex();
        let tag: String = digest.chars().take(16).collect();
        // One name per upload, so two uploads never write the same temporary file.
        let part = dir.join(format!(
            ".{id}-{}-{}.part",
            std::process::id(),
            PART.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::write(&part, bytes).map_err(io)?;
        let d = match engine_images::describe(&part) {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return Err(EngineError::invalid("body", e.to_string()));
            }
        };
        // Read, replace and delete happen under one lock, so no file is left without a row.
        let _lock = self
            .inner
            .image_edit
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let images = &self.r().images;
        let all = images.list(ImageOwner::Item, id)?;
        let count = all
            .iter()
            .filter(|i| names.contains(&i.kind.as_str()))
            .count();
        // Jellyfin: only backdrops are a list. A new one is appended; an index replaces one that
        // exists (or appends when it is past the end). Every other type has just one picture.
        let index = if stored == "backdrop" {
            index.map_or(count as u32, |i| i.min(count as u32))
        } else {
            0
        };
        let path = dir.join(format!("{id}-{stored}-{index}-{}.{ext}", &tag[..12]));
        std::fs::rename(&part, &path).map_err(io)?;
        let old: Vec<ImageRow> = all
            .into_iter()
            .filter(|i| i.idx == index && names.contains(&i.kind.as_str()))
            .collect();
        let put = (|| {
            for o in &old {
                images.delete_one(ImageOwner::Item, id, &o.kind, index)?;
            }
            images.set(ImageRow {
                id: Id::from_bytes(
                    *blake3::hash(format!("{id}{stored}{index}").as_bytes())
                        .as_bytes()
                        .first_chunk::<16>()
                        .unwrap_or(&[0; 16]),
                ),
                owner: ImageOwner::Item,
                owner_id: id,
                kind: stored.to_owned(),
                idx: index,
                source: "user".to_owned(),
                path: path.to_string_lossy().into_owned(),
                width: Some(d.width),
                height: Some(d.height),
                blurhash: Some(d.blurhash),
                dominant_rgb: Some(d.dominant_rgb),
                tag,
                fetched_at: self.now(),
            })
        })();
        if let Err(e) = put {
            self.remove_own_file(&path.to_string_lossy(), Path::new(""));
            return Err(e);
        }
        for o in old {
            self.remove_own_file(&o.path, &path);
        }
        Ok(())
    }

    /// `Ok` for an administrator who can see the item (checked before a body is decoded).
    pub fn check_image_admin(&self, s: &Session, id: Id) -> Result<()> {
        Self::collection_admin(s)?;
        self.visible_row(s, id).map(|_| ())
    }

    /// Removes the picture of `kind` at `index`. A picture the engine stored itself loses its
    /// file; a file in the library is never deleted (the next scan may list it again).
    pub fn delete_item_image(&self, s: &Session, id: Id, kind: &str, index: u32) -> Result<()> {
        Self::collection_admin(s)?;
        self.visible_row(s, id)?;
        let (stored, names) =
            kind_names(kind).ok_or_else(|| EngineError::invalid("type", "not an image type"))?;
        let _lock = self
            .inner
            .image_edit
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let images = &self.r().images;
        let all = images.list(ImageOwner::Item, id)?;
        // Jellyfin answers 204 for a picture that is not there.
        let gone: Vec<&ImageRow> = all
            .iter()
            .filter(|i| i.idx == index && names.contains(&i.kind.as_str()))
            .collect();
        for r in &gone {
            images.delete_one(ImageOwner::Item, id, &r.kind, index)?;
        }
        // Backdrops move up, so the list has no gap.
        if stored == "backdrop" && !gone.is_empty() {
            let mut later: Vec<&ImageRow> = all
                .iter()
                .filter(|i| i.idx > index && names.contains(&i.kind.as_str()))
                .collect();
            later.sort_by_key(|i| i.idx);
            for r in later {
                images.delete_one(ImageOwner::Item, id, &r.kind, r.idx)?;
                let mut moved = r.clone();
                moved.idx = r.idx - 1;
                moved.id = Id::from_bytes(
                    *blake3::hash(format!("{id}{}{}", moved.kind, moved.idx).as_bytes())
                        .as_bytes()
                        .first_chunk::<16>()
                        .unwrap_or(&[0; 16]),
                );
                images.set(moved)?;
            }
        }
        for r in gone {
            self.remove_own_file(&r.path, Path::new(""));
        }
        Ok(())
    }

    /// Deletes `path` when it is a plain file directly inside the upload dir (and not `keep`).
    fn remove_own_file(&self, path: &str, keep: &Path) {
        let Some(dir) = &self.inner.upload_dir else {
            return;
        };
        let p = Path::new(path);
        let own = p.parent() == Some(dir.as_path())
            && p != keep
            && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
        if own {
            let _ = std::fs::remove_file(p);
        }
    }

    /// `(chapter index, tag)` of the chapter pictures an item has (clients ask for a chapter
    /// picture only when its tag is listed).
    pub fn chapter_image_tags(&self, item: Id) -> Result<Vec<(u32, String, i64)>> {
        Ok(self
            .r()
            .images
            .list(ImageOwner::Item, item)?
            .into_iter()
            .filter(|i| i.kind == "chapter")
            .map(|i| (i.idx, i.tag, i.fetched_at))
            .collect())
    }

    /// "Save metadata to NFO" of a library (default off, as in Jellyfin). A switch an older
    /// version stored as a setting still counts.
    pub fn library_save_nfo(&self, lib: Id) -> bool {
        self.library_options(lib).nfo_write
            || self
                .r()
                .settings
                .get(&setting_key(lib))
                .ok()
                .flatten()
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
    }

    /// Turns "Save metadata to NFO" on or off for one library. Administrators only.
    pub fn set_library_save_nfo(&self, s: &Session, lib: Id, on: bool) -> Result<()> {
        self.set_library_options(
            s,
            lib,
            LibraryOptionsPatch {
                nfo_write: Some(on),
                ..Default::default()
            },
        )
        .map(|_| ())
    }

    /// The switches of a library; the defaults for a library that is gone.
    pub fn library_options(&self, lib: Id) -> LibraryOptions {
        self.r()
            .libraries
            .get(lib)
            .map(|l| l.options)
            .unwrap_or_default()
    }

    /// The library with its language, country and switches. Administrators only.
    pub fn library_settings(&self, s: &Session, lib: Id) -> Result<engine_domain::Library> {
        Self::collection_admin(s)?;
        self.r().libraries.get(lib)
    }

    /// Administrators only; logged. The library goes with its titles, never a file, and its folders do not become one
    /// again by themselves. Watch state hangs on the content and is there again when somebody adds the folder.
    pub fn remove_library(&self, s: &Session, lib: Id) -> Result<()> {
        self.require_admin(s)?;
        let name = self.r().libraries.get(lib)?.name;
        self.r().libraries.remove(lib)?;
        self.audit(s, "library", &("removed", name));
        Ok(())
    }

    /// Administrators only; logged. One line of 1 to 128 characters that no other library has.
    /// Titles, watch state, lists, pictures and rights hang on ids and stay.
    pub fn rename_library(&self, s: &Session, lib: Id, name: &str) -> Result<String> {
        self.require_admin(s)?;
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
            return Err(engine_domain::EngineError::invalid(
                "name",
                "1 to 128 characters in one line",
            ));
        }
        let was = self.r().libraries.get(lib)?.name;
        let now = self.r().libraries.rename(lib, name)?.name;
        self.audit(s, "library", &("name", was, &now));
        Ok(now)
    }

    /// Changes the given library settings and keeps the rest. Administrators only. The metadata
    /// language only applies to what is read from now on; nothing is scanned or deleted here.
    pub fn set_library_options(
        &self,
        s: &Session,
        lib: Id,
        patch: LibraryOptionsPatch,
    ) -> Result<engine_domain::Library> {
        Self::collection_admin(s)?;
        let cur = self.r().libraries.get(lib)?;
        let language = match patch.language {
            Some(l) => clean_code("language", &l, valid_language)?,
            None => cur.language.clone(),
        };
        let country = match patch.country {
            Some(c) => clean_code("country", &c, valid_country)?,
            None => cur.country.clone(),
        };
        let mut o = cur.options;
        o.nfo_read = patch.nfo_read.unwrap_or(o.nfo_read);
        o.nfo_write = patch.nfo_write.unwrap_or(o.nfo_write);
        o.chapter_images = patch.chapter_images.unwrap_or(o.chapter_images);
        o.trickplay = patch.trickplay.unwrap_or(o.trickplay);
        o.intro_detection = patch.intro_detection.unwrap_or(o.intro_detection);
        o.watch = patch.watch.unwrap_or(o.watch);
        let out = self.r().libraries.set_options(lib, language, country, o)?;
        if !o.nfo_write {
            // The older setting must not switch it on again.
            let _ = self.r().settings.set(
                &setting_key(lib),
                serde_json::Value::Bool(false),
                self.now(),
            );
        }
        Ok(out)
    }

    /// Writes the NFO of a movie or an episode next to its media file, when its library opted in.
    /// Best effort: a failure is logged and never fails the edit. Returns the file written.
    pub(crate) fn save_nfo_after_edit(&self, id: Id) -> Option<PathBuf> {
        match self.try_save_nfo(id) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(item = %id, error = %e, "NFO not written");
                None
            }
        }
    }

    fn try_save_nfo(&self, id: Id) -> Result<Option<PathBuf>> {
        let Some(row) = self.r().items.by_id(id)? else {
            return Ok(None);
        };
        if !self.library_save_nfo(row.library_id) || root_name(row.kind).is_none() {
            return Ok(None);
        }
        let (genres, studios, people) = match &self.inner.meta {
            Some(m) => (
                m.values(id, "genre")?,
                m.values(id, "studio")?,
                m.people(id)?,
            ),
            None => Default::default(),
        };
        let set = match (&self.inner.meta, row.kind) {
            (Some(m), ItemKind::Movie) => m.collections_of(id)?.into_iter().next().map(|c| c.1),
            _ => None,
        };
        let show_title = if row.kind == ItemKind::Episode {
            let mut p = row.parent_id;
            let mut title = None;
            for _ in 0..3 {
                let Some(pid) = p else { break };
                let Some(r) = self.r().items.by_id(pid)? else {
                    break;
                };
                if r.kind == ItemKind::Series {
                    title = Some(r.title);
                    break;
                }
                p = r.parent_id;
            }
            title
        } else {
            None
        };
        if matches!(row.kind, ItemKind::Series | ItemKind::Season) {
            return self.save_show_nfo(&row, &genres, &studios, &people);
        }
        let Some(file) = row
            .files
            .iter()
            .find(|f| f.missing_since.is_none() && f.part_no.is_none_or(|p| p <= 1))
        else {
            return Ok(None);
        };
        let io = |e: std::io::Error| EngineError::Io(e.to_string());
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        let lib = self.r().libraries.get(row.library_id)?;
        let stem = Path::new(&file.name)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && !s.contains(['/', '\\']) && *s != "..")
            .ok_or_else(|| EngineError::invalid("name", "no usable file name"))?
            .to_owned();
        let parent = std::fs::canonicalize(&dir.path).map_err(io)?;
        let roots: Vec<PathBuf> = lib
            .roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .collect();
        if !roots.iter().any(|r| parent.starts_with(r)) {
            return Err(EngineError::Forbidden);
        }
        // Jellyfin: a movie in a folder of its own is `movie.nfo`; in a shared folder (or the
        // library root) it is `<name>.nfo`. Episodes always use their file name.
        let own_folder = row.kind == ItemKind::Movie
            && !roots.contains(&parent)
            && videos_in(&parent) <= row.files.iter().filter(|f| f.dir_id == file.dir_id).count();
        let name = if own_folder { "movie".to_owned() } else { stem };
        let input = NfoInput {
            row: &row,
            genres: &genres,
            studios: &studios,
            people: &people,
            set,
            show_title,
        };
        write_nfo_file(&parent, &name, &input)
    }

    /// `tvshow.nfo` in the series folder and `season.nfo` in a season folder. The folder is the one
    /// the first episode lies in (its parent for a series whose episodes sit in season folders). A
    /// season whose episodes lie in the series folder has no folder of its own: nothing is written.
    fn save_show_nfo(
        &self,
        row: &ItemRow,
        genres: &[String],
        studios: &[String],
        people: &[engine_domain::PersonView],
    ) -> Result<Option<PathBuf>> {
        let io = |e: std::io::Error| EngineError::Io(e.to_string());
        let page = self.r().items.query(&engine_domain::ItemQuery {
            parent: Some(row.id),
            recursive: true,
            kinds: vec![ItemKind::Episode],
            hide_missing: true,
            limit: 1,
            ..engine_domain::ItemQuery::default()
        })?;
        let Some(file) = page
            .items
            .first()
            .and_then(|e| e.files.iter().find(|f| f.missing_since.is_none()))
        else {
            return Ok(None);
        };
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        let ep_dir = std::fs::canonicalize(&dir.path).map_err(io)?;
        let in_season_dir = ep_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| swiftly_naming::parse_season_dir(n).is_some());
        let (target_dir, name) = if row.kind == ItemKind::Season {
            if !in_season_dir {
                return Ok(None);
            }
            (ep_dir, "season")
        } else if in_season_dir {
            match ep_dir.parent() {
                Some(p) => (p.to_path_buf(), "tvshow"),
                None => return Ok(None),
            }
        } else {
            (ep_dir, "tvshow")
        };
        let lib = self.r().libraries.get(row.library_id)?;
        let roots: Vec<PathBuf> = lib
            .roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .collect();
        // Inside a library root, and never the root itself (that folder belongs to every show).
        if roots.contains(&target_dir) || !roots.iter().any(|r| target_dir.starts_with(r)) {
            return Ok(None);
        }
        let input = NfoInput {
            row,
            genres,
            studios,
            people,
            set: None,
            show_title: None,
        };
        write_nfo_file(&target_dir, name, &input)
    }
}

/// Merges and writes `<parent>/<name>.nfo`: no link is followed, unknown tags stay, an unchanged
/// file is not touched, and the new text goes through a fresh temporary file and a rename.
fn write_nfo_file(parent: &Path, name: &str, input: &NfoInput<'_>) -> Result<Option<PathBuf>> {
    let io = |e: std::io::Error| EngineError::Io(e.to_string());
    let target = parent.join(format!("{name}.nfo"));
    let existing = match std::fs::symlink_metadata(&target) {
        Ok(m) if !m.is_file() => {
            return Err(EngineError::invalid("nfo", "target is not a plain file"));
        }
        // A file that cannot be merged (another encoding, far too large) stays as it is.
        Ok(m) if m.len() <= 1024 * 1024 => Some(std::fs::read_to_string(&target).map_err(io)?),
        Ok(_) => return Err(EngineError::invalid("nfo", "the file there is too large")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(io(e)),
    };
    let Some(xml) = render_nfo(input, existing.as_deref()) else {
        return Ok(None);
    };
    if existing.as_deref() == Some(xml.as_str()) {
        return Ok(Some(target));
    }
    let tmp = parent.join(format!(".{name}.nfo.tmp"));
    let _ = std::fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(io)?;
        f.write_all(xml.as_bytes()).map_err(io)?;
    }
    std::fs::rename(&tmp, &target).map_err(io)?;
    Ok(Some(target))
}

/// How many video files lie directly in `dir`.
fn videos_in(dir: &Path) -> usize {
    const EXT: &[&str] = &[
        "mkv", "mp4", "m4v", "avi", "mov", "ts", "m2ts", "wmv", "mpg", "mpeg", "webm", "iso", "flv",
    ];
    std::fs::read_dir(dir).map_or(0, |d| {
        d.filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| EXT.contains(&x.to_ascii_lowercase().as_str()))
            })
            .count()
    })
}
