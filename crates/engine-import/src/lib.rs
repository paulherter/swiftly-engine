//! Move from Jellyfin: read a COPY of `jellyfin.db` read-only and bring users,
//! passwords, watch state, favourites, "date added" and provider ids into the engine. Idempotent: a second
//! run over the same file changes nothing. A dry run reports what a real run would do.

mod apply;
mod avatar_url;
mod avatars;
mod detect;
mod doubt;
mod encoding;
mod gone;
mod habits;
mod http;
mod jellyfin;
mod jellyfin_legacy;
mod kept;
mod libraries;
mod library_options;
mod matcher;
mod music;
mod own;
mod plan;
mod playlists;
mod plex;
mod progress;
mod report;
mod rights;
mod scale;
mod seerr;
mod signins;
mod source;
mod stock;
mod suggest;
mod tags;
mod time;
mod unified;

use std::path::Path;

pub use avatar_url::UrlAvatars;
pub use avatars::AvatarOptions;
pub use detect::{DetectOptions, Detected, OwnServer, detect, is_known_db_file};
pub use encoding::companions;
pub use engine_db::Store;
pub use engine_domain::Result;
pub use http::{Flavor, HttpReader, Probe, probe_server, who_signs_in};
pub use jellyfin::{JellyfinReader, probe as probe_jellyfin};
pub use kept::Kept;
pub use libraries::{
    LanguageReport, LeftOut, LibrariesReport, LibraryReport, LibrarySetup, MediaFolders,
    RootReport, left_out_folders, take_over, waits_for_scan,
};
pub use plan::Options;
pub use plex::{PlexDbReader, PlexProbe, PlexReader, PlexTv, probe_plex_db, probe_plex_server};
pub use progress::{At, Progress, Step};
pub use report::{
    AccessNote, CollectionsReport, DataReport, ItemChanges, KindMatch, NotShown, PlaylistsReport,
    Renamed, Report, TranscodingReport, Unmatched, UsersReport,
};
pub use seerr::{Problem, SeerrData, SeerrReport, SeerrRequest, UnmatchedUser, run_seerr};
pub use source::{
    MusicKind, SourceReader, SrcCollection, SrcData, SrcDb, SrcEncoding, SrcExcluded, SrcFile,
    SrcFolderTags, SrcItem, SrcKind, SrcLibrary, SrcLibraryOptions, SrcMark, SrcMusic, SrcPlaylist,
    SrcRights, SrcSchedule, SrcTrack, SrcUser,
};
pub use suggest::{SAMPLES, Suggestion, suggest};
pub use unified::{
    Mode, Request, Source, libraries_request, libraries_request_with, run_request,
    run_request_with, suggest_from_samples, suggest_request,
};

/// Reads `jellyfin_db` and, unless `opts.dry_run`, writes the result into `store` in one transaction.
pub fn run(store: &Store, jellyfin_db: &Path, opts: &Options) -> Result<Report> {
    run_with_avatars(store, jellyfin_db, opts, None)
}

/// Like [`run`], and copies the users' avatar files from `avatars.images_dir` into the engine
/// for users that have none yet.
pub fn run_with_avatars(
    store: &Store,
    jellyfin_db: &Path,
    opts: &Options,
    avatars: Option<&AvatarOptions>,
) -> Result<Report> {
    run_source(store, &JellyfinReader::new(jellyfin_db), opts, avatars)
}

/// The same import for any [`SourceReader`] (Jellyfin today; Emby and Plex plug in here).
pub fn run_source(
    store: &Store,
    reader: &dyn SourceReader,
    opts: &Options,
    avatars: Option<&AvatarOptions>,
) -> Result<Report> {
    run_with(store, reader, opts, avatars, &Progress::default(), &|| {})
}

/// `meanwhile` runs between planning and writing: the engine does not stand still in between.
fn run_with(
    store: &Store,
    reader: &dyn SourceReader,
    opts: &Options,
    avatars: Option<&AvatarOptions>,
    progress: &Progress,
    meanwhile: &dyn Fn(),
) -> Result<Report> {
    let p = plan::plan(store, reader, opts)?;
    meanwhile();
    progress.go_on()?;
    let mut report = p.report.clone();
    let list = p.avatars.clone();
    if !opts.dry_run {
        progress.set(Step::Write, 0, 0);
        apply::apply(store, p)?;
    }
    avatars::run(store, &list, avatars, opts.dry_run, &mut report);
    Ok(report)
}

#[doc(hidden)]
pub mod internals {
    pub use crate::matcher::{EIndex, EItem, norm_name};
    pub use crate::plan::{Rec, combine};

    /// [`crate::run_source`] with something that happens between planning and writing.
    pub fn run_meanwhile(
        store: &engine_db::Store,
        reader: &dyn crate::SourceReader,
        opts: &crate::Options,
        meanwhile: &dyn Fn(),
    ) -> engine_domain::Result<crate::Report> {
        crate::run_with(store, reader, opts, None, &Default::default(), meanwhile)
    }
}
