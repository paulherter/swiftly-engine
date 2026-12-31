//! One entry for every source (IMP-4): `Request { source, mode, ... }` picks the reader, the
//! rest of the import is shared. The caller has already checked that file paths lie inside the
//! import folder (`<config>/import`); addresses are checked by the readers themselves.

use std::path::PathBuf;

use engine_auth::avatar::AvatarStore;
use engine_domain::{EngineError, Result};

use crate::suggest::{SAMPLES, Suggestion, suggest};
use crate::{
    AvatarOptions, Flavor, HttpReader, JellyfinReader, Options, PlexDbReader, PlexReader, Progress,
    Report, SourceReader, Step, Store, UrlAvatars,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Jellyfin,
    Emby,
    Plex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A COPY of the server's database file.
    File,
    /// The running server, over its HTTP API.
    Api,
}

pub struct Request {
    pub source: Source,
    pub mode: Mode,
    /// The database file (`File`) or the server address (`Api`).
    pub location: String,
    /// Admin API key (Jellyfin/Emby) or Plex token; never logged.
    pub token: Option<String>,
    pub path_maps: Vec<(String, String)>,
    pub dry_run: bool,
    /// Folder with copies of avatar files (database sources).
    pub images_dir: Option<PathBuf>,
    /// Plex only: a 5-star rating becomes a favourite.
    pub favourites_from_ratings: bool,
}

fn bad(field: &str, message: &str) -> EngineError {
    EngineError::invalid(field, message)
}

fn reader(req: &Request, progress: &Progress) -> Result<Box<dyn SourceReader>> {
    let token = || {
        req.token
            .clone()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| bad("token", "an administrator API key or token is needed"))
    };
    Ok(match (req.source, req.mode) {
        (Source::Jellyfin, Mode::File) => Box::new(JellyfinReader::new(&req.location)),
        (Source::Plex, Mode::File) => Box::new(
            PlexDbReader::new(&req.location).favourites_from_ratings(req.favourites_from_ratings),
        ),
        (Source::Emby, Mode::File) => {
            return Err(bad(
                "mode",
                "Emby is imported through its address and an API key (mode api)",
            ));
        }
        (Source::Jellyfin, Mode::Api) => {
            let r = HttpReader::new(Flavor::Jellyfin, &req.location, token()?);
            Box::new(r.with_progress(progress.clone()))
        }
        (Source::Emby, Mode::Api) => {
            let r = HttpReader::new(Flavor::Emby, &req.location, token()?);
            Box::new(r.with_progress(progress.clone()))
        }
        (Source::Plex, Mode::Api) => Box::new(
            PlexReader::new(&req.location, token()?)
                .favourites_from_ratings(req.favourites_from_ratings),
        ),
    })
}

/// Reads the source and imports (or, on a dry run, only reports).
pub fn run_request(store: &Store, req: &Request, avatars: Option<&AvatarStore>) -> Result<Report> {
    run_request_with(store, req, avatars, &Progress::default())
}

/// [`run_request`] that says where it is and can be cancelled.
pub fn run_request_with(
    store: &Store,
    req: &Request,
    avatars: Option<&AvatarStore>,
    progress: &Progress,
) -> Result<Report> {
    progress.go_on()?;
    let r = reader(req, progress)?;
    let opts = Options {
        path_maps: req.path_maps.clone(),
        dry_run: req.dry_run,
    };
    let ao = avatars.map(|s| AvatarOptions {
        images_dir: req
            .images_dir
            .clone()
            .unwrap_or_else(|| s.dir().to_path_buf()),
        store: s.clone(),
        urls: (req.mode == Mode::Api)
            .then(|| UrlAvatars::new(Some(&req.location), req.token.as_deref())),
    });
    // Database sources only copy avatars when the admin gave a folder.
    let ao = ao.filter(|a| req.mode == Mode::Api || req.images_dir.is_some() || a.urls.is_some());
    crate::run_with(store, r.as_ref(), &opts, ao.as_ref(), progress, &|| {})
}

/// Reads the source and takes over its libraries (or, on a dry run, only says what it would do).
/// Also returns the libraries that have to be scanned now.
pub fn libraries_request(
    store: &Store,
    req: &Request,
    setup: &crate::LibrarySetup<'_>,
) -> Result<(crate::LibrariesReport, Vec<engine_domain::Id>)> {
    libraries_request_with(store, req, setup, &Progress::default())
}

/// [`libraries_request`] that says where it is and can be cancelled.
pub fn libraries_request_with(
    store: &Store,
    req: &Request,
    setup: &crate::LibrarySetup<'_>,
    progress: &Progress,
) -> Result<(crate::LibrariesReport, Vec<engine_domain::Id>)> {
    progress.go_on()?;
    // Whoever looks again wants to see what is there now.
    if let Some(kept) = progress.titles().filter(|_| setup.dry_run) {
        kept.forget();
    }
    let src = reader(req, progress)?.read_places()?;
    crate::libraries::check(&src)?;
    progress.go_on()?;
    if !setup.dry_run {
        progress.set(Step::Write, 0, 0);
    }
    crate::libraries::take_over(store, &src, setup)
}

/// Reads the source and proposes path maps from [`SAMPLES`] of its file paths.
pub fn suggest_request(store: &Store, req: &Request) -> Result<Vec<Suggestion>> {
    let db = reader(req, &Progress::default())?.read_places()?;
    let samples: Vec<String> = db.items.iter().filter_map(|i| i.path.clone()).collect();
    let ix = store.db().read_blocking(crate::matcher::read_engine)?;
    let engine: Vec<String> = ix.files.values().flatten().cloned().collect();
    Ok(suggest(&samples, &engine))
}

/// The same proposal from paths the caller already has (at most [`SAMPLES`] are looked at).
pub fn suggest_from_samples(store: &Store, samples: &[String]) -> Result<Vec<Suggestion>> {
    let ix = store.db().read_blocking(crate::matcher::read_engine)?;
    let engine: Vec<String> = ix.files.values().flatten().cloned().collect();
    let n = samples.len().min(SAMPLES * 5);
    Ok(suggest(&samples[..n], &engine))
}
