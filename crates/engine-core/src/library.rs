use std::collections::{HashMap, HashSet};

use engine_domain::{
    ChildCounts, EngineError, FileKind, FileRow, Id, ImageOwner, ImageRow, ItemKind, ItemQuery,
    ItemRow, LibraryKind, NetTrailer, Page, Policy, Result, SeriesStatus, SortField, SortOrder,
    Tier1Info, UserItemData, WATCHED_AGAIN_MS,
};

use crate::{Core, Session};

/// One playable file of an item with its probed header data.
#[derive(Debug, Clone)]
pub struct SourceView {
    pub file: FileRow,
    pub info: Option<Tier1Info>,
    /// Subtitle files next to the video, in stream order (index = [`external_base`] + position).
    pub external: Vec<engine_ffmpeg::subs::Sidecar>,
    /// Where the file lies on this server (`dir.path/name`). Only for callers that may see it.
    pub path: Option<std::path::PathBuf>,
    /// A DVD folder (`VIDEO_TS`): the VOBs of the main title set in play order (absolute server
    /// paths). Then `file` is the first VOB with the summed size, `info` carries the summed
    /// duration, and the item has this ONE source. Empty for every other file.
    pub disc_parts: Vec<std::path::PathBuf>,
    /// A cue sheet track: the slice of the (album) file this item is. Its `info.duration_ms` is
    /// the length of the slice, not of the file.
    pub cue: Option<engine_domain::CueTrack>,
    /// What the person who asks wants to hear and read (films and episodes); see `tracks`.
    pub wish: Option<std::sync::Arc<crate::TrackWish>>,
}

/// A VOB of a DVD folder: the scan gives these a `part_no` (their play order).
pub(crate) fn is_disc_part(f: &engine_domain::FileRow) -> bool {
    f.kind == FileKind::Video
        && f.part_no.is_some()
        && std::path::Path::new(&f.name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vob"))
}

/// A film that is split in parts (`Movie cd1.avi`, `Movie cd2.avi`): two or more live video files
/// with a part number, none of them a DVD part. A whole file beside the parts plays alone, so
/// such a film is not in parts.
pub(crate) fn is_multipart(row: &ItemRow) -> bool {
    if !matches!(
        row.kind,
        ItemKind::Movie | ItemKind::Episode | ItemKind::Video | ItemKind::Extra
    ) {
        return false;
    }
    let mut live = row.files.iter().filter(|f| {
        f.missing_since.is_none() && f.unreadable_since.is_none() && f.kind == FileKind::Video
    });
    let mut n = 0;
    live.all(|f| {
        n += 1;
        f.part_no.is_some() && !is_disc_part(f)
    }) && n >= 2
}

/// A player stops a moment before the last frame: this close to its end a part counts as over.
const PART_END_MS: i64 = 2_000;

/// The part that plays at `pos` of the whole film. A part of unknown length is never passed.
pub fn part_at(parts: &[PartView], pos: i64) -> usize {
    let mut at = 0;
    for (i, p) in parts.iter().enumerate().skip(1) {
        let before = &parts[i - 1];
        if before.duration_ms <= 0 || pos + PART_END_MS < p.offset_ms {
            break;
        }
        at = i;
    }
    at
}

/// The sources are the parts of one film (two or more video files with a part number, none of
/// them a DVD part), on what the play list already holds.
pub(crate) fn are_parts(sources: &[SourceView]) -> bool {
    sources
        .iter()
        .filter(|s| {
            let f = &s.file;
            f.kind == FileKind::Video && f.part_no.is_some() && !is_disc_part(f)
        })
        .count()
        >= 2
}

/// One part of a multi-part film: its file, its length and where it starts inside the whole film.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartView {
    pub file_id: Id,
    pub part_no: u32,
    pub duration_ms: i64,
    pub offset_ms: i64,
}

/// One row of `/Artists`: an album artist (an item) or a person named only on tracks.
#[derive(Debug, Clone)]
pub enum ArtistSlot {
    Real(Box<ItemView>),
    Guest(String),
}

/// An item plus everything an adapter needs to describe it for one user.
#[derive(Debug, Clone)]
pub struct ItemView {
    pub row: ItemRow,
    pub data: Option<UserItemData>,
    pub images: Vec<ImageRow>,
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    /// Cast and crew; filled for the detail call only.
    pub people: Vec<engine_domain::PersonView>,
    /// Primary image tag per person id.
    pub person_tags: HashMap<Id, String>,
    /// Trailers on the net, best first; filled for the detail call and by [`Core::load_trailers`].
    pub trailers: Vec<NetTrailer>,
    /// Whether a series still runs.
    pub series_status: Option<SeriesStatus>,
    pub counts: Option<ChildCounts>,
    /// Series name and id (episodes, seasons).
    pub series: Option<(Id, String)>,
    /// Images of that series (episodes, seasons): clients show them when the item has none of its own.
    pub series_images: Vec<ImageRow>,
    /// Season name, id and number (episodes).
    pub season: Option<(Id, String, Option<u32>)>,
    /// Filled only for the detail call.
    pub sources: Vec<SourceView>,
    /// A film in several files: its parts in play order (empty for every other item). The view of
    /// one part ([`ItemView::as_part`]) holds that part and the ones after it.
    pub parts: Vec<PartView>,
    /// Containers (series, season, album): children the user has not played.
    pub unplayed: Option<u32>,
    /// Tracks and albums: where they sit in the music tree.
    pub music: Option<MusicRefs>,
    /// Photos: what the scan read from the header.
    pub photo: Option<engine_domain::PhotoExif>,
    /// Books and audiobooks: author, series and ids; parts and chapters in the detail call.
    pub book: Option<BookView>,
}

impl ItemView {
    /// A container with something in it and nothing left to play.
    pub fn all_played(&self) -> bool {
        self.unplayed == Some(0) && self.counts.is_some_and(|c| c.recursive > 0)
    }

    /// The film as one of its parts, the way Jellyfin apps know the further files of a film: an
    /// item of its own (its id is the file's) with that file, its length and the place inside it.
    /// `None` when `file` is no part of this film.
    pub fn as_part(&self, file: Id) -> Option<ItemView> {
        let at = self.parts.iter().position(|p| p.file_id == file)?;
        let part = self.parts[at].clone();
        let mut v = self.clone();
        v.row.id = part.file_id;
        v.row.runtime_ms = (part.duration_ms > 0).then_some(part.duration_ms);
        v.sources.retain(|s| s.file.id == file);
        v.parts.drain(..at);
        if let Some(d) = v.data.as_mut() {
            let end = part.offset_ms + part.duration_ms;
            let last = v.parts.len() == 1;
            // A part behind the person's place is seen, one ahead of it is not started.
            if !last && part.duration_ms > 0 && d.position_ms + PART_END_MS >= end {
                d.played = true;
                d.position_ms = 0;
            } else {
                d.position_ms = (d.position_ms - part.offset_ms).max(0);
            }
        }
        Some(v)
    }

    /// The part the person goes on with, when that is not the first file of the film.
    pub fn resume_part(&self) -> Option<ItemView> {
        let pos = self.data.as_ref()?.position_ms;
        let at = part_at(&self.parts, pos);
        (at > 0)
            .then(|| self.as_part(self.parts[at].file_id))
            .flatten()
    }
}

/// What a book or audiobook shows beyond the item row.
#[derive(Debug, Clone, Default)]
pub struct BookView {
    pub meta: engine_domain::BookMeta,
    /// Audiobook files in play order (detail call only; an e-book has none).
    pub parts: Vec<BookPart>,
    /// Chapter marks over the whole audiobook (detail call only).
    pub chapters: Vec<BookChapter>,
}

/// One file of an audiobook.
#[derive(Debug, Clone)]
pub struct BookPart {
    pub file_id: Id,
    pub name: String,
    /// 1-based position of the file in the book.
    pub part_no: u32,
    pub size: u64,
    pub duration_ms: i64,
    /// Where the part starts inside the whole book.
    pub offset_ms: i64,
}

/// A chapter mark counted from the start of the whole book.
#[derive(Debug, Clone)]
pub struct BookChapter {
    pub start_ms: i64,
    pub title: String,
    pub part_no: u32,
}

/// The album and artist of a track (an album has only its artist).
#[derive(Debug, Clone, Default)]
pub struct MusicRefs {
    pub album: Option<(Id, String)>,
    pub artist: Option<(Id, String)>,
    /// Primary image tag of the album.
    pub album_image_tag: Option<String>,
    /// Tracks: the artist tag of the file when it names someone else than the album artist
    /// (a compilation, a guest); `None` when the tag is missing or the same person.
    pub track_artist: Option<String>,
    /// Tracks: a sidecar (`.lrc`, `.elrc`, `.txt`) or embedded lyrics exist, as the scan saw it.
    pub has_lyrics: bool,
    /// Tracks: ReplayGain of the file tags; albums: the album gain of their tracks' tags.
    pub gain: Option<engine_domain::Gain>,
}

pub(crate) fn season_no(row: &ItemRow) -> u32 {
    row.numbers.and_then(|n| n.season).unwrap_or(0)
}

pub(crate) fn episode_no(row: &ItemRow) -> u32 {
    row.numbers.and_then(|n| n.episode).unwrap_or(0)
}

/// The season a special (season 0) airs in, if the library says so: Jellyfin's `AiredSeasonNumber`
/// (`AirsAfterSeasonNumber ?? AirsBeforeSeasonNumber`). A regular episode has none here.
pub(crate) fn special_airs_in(row: &ItemRow) -> Option<u32> {
    let n = row.numbers?;
    if n.season != Some(0) {
        return None;
    }
    n.airs_after_season.or(n.airs_before_season)
}

/// Sort key of Jellyfin's `AiredEpisodeOrder` comparer, as a total order: episodes by season,
/// number, then air date; a special with airs info slots before the episode it airs before, at the
/// start of the season it airs before, or after the last episode of the season it airs after;
/// a special without airs info comes first. Specials of one slot go by (before-episode, number).
pub(crate) fn aired_key(row: &ItemRow) -> (i64, i64, i64, i64, i64) {
    let n = row.numbers.unwrap_or_default();
    let season = n.season.map(i64::from);
    let number = n.episode.map_or(-1, i64::from);
    if season == Some(0) {
        let idx = n.episode.map_or(0, i64::from);
        let before_ep = n.airs_before_episode.map_or(0, i64::from);
        if let Some(a) = n.airs_after_season {
            return (i64::from(a), 2, before_ep, idx, 0);
        }
        if let Some(b) = n.airs_before_season {
            return match n.airs_before_episode {
                // Before episode E: after every episode below E, ahead of E itself.
                Some(e) => (i64::from(b), 1, i64::from(e), 0, idx),
                None => (i64::from(b), 0, 0, idx, 0),
            };
        }
        return (-1, 0, 0, idx, 0);
    }
    (season.unwrap_or(-1), 1, number, 1, n.air_date.unwrap_or(0))
}

/// What `/Shows/{id}/Episodes` may ask for ([`crate::Core::episode_page`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpisodeQuery {
    pub season: Option<Id>,
    /// The season by its number; `season` wins.
    pub season_number: Option<u32>,
    /// Drop everything before this episode.
    pub start_item: Option<Id>,
    /// Only the episode before this one, itself and the one after it.
    pub adjacent_to: Option<Id>,
    pub random: bool,
    pub start: u32,
    /// `None` = all of them.
    pub limit: Option<u32>,
}

/// How many random lists keep their order between two pages.
const SHUFFLES_KEPT: usize = 4096;

/// The most rows a list without a limit gives; only stops a runaway request.
const UNPAGED_MAX: usize = 100_000;

/// What `/Items/Latest` asks for.
#[derive(Debug, Clone, Default)]
pub struct LatestQuery {
    pub parent: Option<Id>,
    pub limit: u32,
    /// New episodes collapse into their series, new tracks into their album.
    pub group: bool,
    /// Only these kinds (a series counts through its episodes, an album through its tracks);
    /// empty = what the library holds, and films and series without a library.
    pub kinds: Vec<ItemKind>,
    /// Only titles (or episodes, tracks) the person has or has not watched.
    pub is_played: Option<bool>,
}

/// The entry `is_it` finds, with the one before and the one after it; nothing when it is not there.
pub fn neighbours<T>(list: Vec<T>, is_it: impl Fn(&T) -> bool) -> Vec<T> {
    let Some(at) = list.iter().position(is_it) else {
        return Vec::new();
    };
    list.into_iter()
        .skip(at.saturating_sub(1))
        .take(if at == 0 { 2 } else { 3 })
        .collect()
}

/// How long a NextUp answer is reused (a write of the user clears it at once, a change of the library ends it).
const NEXT_CACHE_MS: i64 = 30_000;

/// Held while a NextUp or Home call of one user runs; a second one is refused.
pub(crate) struct UserGate<'a> {
    core: &'a Core,
    user: Id,
}

impl Drop for UserGate<'_> {
    fn drop(&mut self) {
        self.core
            .inner
            .busy_users
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.user);
    }
}

/// Parameters of `/Shows/NextUp`.
#[derive(Debug, Clone)]
pub struct NextUpQuery {
    pub series: Option<Id>,
    /// A library id.
    pub parent: Option<Id>,
    pub limit: u32,
    pub start: u32,
    /// Offer an episode that is already in progress.
    pub enable_resumable: bool,
    /// Series last watched before this (Unix ms) are skipped.
    pub date_cutoff: Option<i64>,
    /// A series seen to the end goes on behind the episode seen last (`EnableRewatching`).
    pub rewatching: bool,
}

/// Two entries of the same artist: one name, and ids that do not say otherwise. Within a library
/// every entry is somebody of their own.
fn same_artist(a: &ItemRow, b: &ItemRow) -> bool {
    let id = |r: &ItemRow| {
        let mut ids = r.provider_ids.iter();
        ids.find(|(p, _)| *p == engine_domain::Provider::MusicBrainzArtist)
            .map(|(_, id)| id.to_ascii_lowercase())
    };
    a.id == b.id
        || (a.library_id != b.library_id
            && crate::artist_key(&a.title) == crate::artist_key(&b.title)
            && match (id(a), id(b)) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            })
}

/// Who of these is meant by `name`: case does not matter, unless somebody else differs only in
/// that (LISA, LiSA). `None` also when the name alone cannot tell.
pub fn one_artist_named(artists: Vec<ItemView>, name: &str) -> Option<ItemView> {
    let key = crate::artist_key(name);
    let mut all: Vec<ItemView> = artists
        .into_iter()
        .filter(|v| crate::artist_key(&v.row.title) == key)
        .collect();
    if all.iter().any(|v| v.row.title == name.trim()) {
        all.retain(|v| v.row.title == name.trim());
    }
    let first = all.first()?;
    let one = all.iter().all(|v| same_artist(&first.row, &v.row));
    one.then(|| all.swap_remove(0))
}

impl Core {
    /// The metadata language that names the genres: the one chosen (`metadata.language`), else the
    /// one the server found, as for titles and texts; else English.
    pub(crate) fn genre_language(&self) -> String {
        self.settings()
            .get_string(crate::settings::Key::MetadataLanguage)
            .ok()
            .filter(|l| !l.trim().is_empty())
            .or_else(|| self.inner.default_language.clone())
            .unwrap_or_else(|| "en".into())
    }

    /// The metadata language and country in use (`de-DE` and `DE` give `de` and `DE`); English and
    /// the US while nothing is chosen or found.
    pub fn metadata_locale(&self) -> (String, String) {
        let get = |k| self.settings().get_string(k).unwrap_or_default();
        let two = |s: &str| {
            let s = s.trim();
            (s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic())).then(|| s.to_owned())
        };
        let chosen = self.genre_language();
        let mut parts = chosen.split(['-', '_']);
        let language = parts.next().and_then(two).map(|l| l.to_lowercase());
        let country = two(&get(crate::settings::Key::MetadataCountry))
            .or_else(|| parts.next().and_then(two))
            .or_else(|| language.clone().filter(|l| l != "en"))
            .map(|c| c.to_uppercase());
        (
            language.unwrap_or_else(|| "en".into()),
            country.unwrap_or_else(|| "US".into()),
        )
    }

    /// The EXIF summary of a photo (date taken, camera, orientation, size), read from the header
    /// data stored at scan time. `NotFound` for an item that is not a visible photo.
    pub fn photo_info(&self, s: &Session, id: Id) -> Result<(ItemRow, engine_domain::PhotoExif)> {
        let row = self.visible_row(s, id)?;
        if row.kind != ItemKind::Photo {
            return Err(EngineError::NotFound);
        }
        let exif = row
            .files
            .iter()
            .find(|f| f.missing_since.is_none())
            .or(row.files.first())
            .and_then(|f| self.r().files.media_info(f.id).ok().flatten())
            .and_then(|i| i.tags)
            .and_then(|t| t.exif)
            .unwrap_or_default();
        Ok((row, exif))
    }
}

fn top_level_kinds(kind: LibraryKind) -> Vec<ItemKind> {
    match kind {
        LibraryKind::Movies => vec![ItemKind::Movie, ItemKind::Collection],
        LibraryKind::Shows => vec![ItemKind::Series],
        LibraryKind::Music => vec![ItemKind::Artist],
        LibraryKind::Videos => vec![ItemKind::Video],
        LibraryKind::Photos => vec![
            ItemKind::PhotoAlbum,
            ItemKind::Folder,
            ItemKind::Photo,
            ItemKind::Video,
        ],
        LibraryKind::Books => vec![ItemKind::Book, ItemKind::AudioBook],
        LibraryKind::Mixed => vec![
            ItemKind::Movie,
            ItemKind::Collection,
            ItemKind::Series,
            ItemKind::Video,
        ],
        _ => Vec::new(),
    }
}

/// The files of the film are its parts (cd1, cd2, a DVD folder), not versions of it.
fn in_parts(row: &ItemRow) -> bool {
    (row.files.iter())
        .any(|f| f.missing_since.is_none() && (f.part_no.is_some() || is_disc_part(f)))
}

/// What the sources of a list are made of, read in one go.
#[derive(Default)]
pub(crate) struct SourceFacts {
    infos: HashMap<Id, engine_domain::Tier1Info>,
    cues: HashMap<Id, engine_domain::CueTrack>,
    dirs: HashMap<Id, engine_domain::DirRow>,
}

/// Whether a file of an item of this kind is something to play, read or load.
fn is_source(kind: ItemKind, f: &FileRow) -> bool {
    f.missing_since.is_none()
        && f.unreadable_since.is_none()
        && match f.kind {
            FileKind::Video | FileKind::Audio => true,
            // A photo's original and an e-book's file are their one source.
            FileKind::Image => kind == ItemKind::Photo,
            FileKind::Book => kind == ItemKind::Book,
            _ => false,
        }
}

/// Merges one series, movie or episode that exists twice: in two libraries or in two folders
/// of one library. Same TMDB id, for a movie also the same IMDb id, or same name (and year for a movie; a series folder may or may
/// not carry the year), unless both carry different TMDB ids. An episode is the same when its
/// series is the same by that rule and season and episode number match. Everything else is
/// never merged.
#[derive(Default)]
pub(crate) struct TitleSeen {
    /// Per kind, for an episode also per season and episode number (else zeros).
    seen: HashMap<(ItemKind, u32, u32), SeenIdents>,
    /// The IMDb ids of the movies kept, and whether each had a TMDB id.
    imdb: HashMap<String, bool>,
    /// Season id to the identity of its series.
    series_of: HashMap<Id, Option<Ident>>,
    /// Films to their versions in the same library, and the versions of the films kept.
    versions: HashMap<Id, Vec<Id>>,
    taken: HashSet<Id>,
}

/// The identities seen so far, found by TMDB id and by name instead of one after the other.
#[derive(Default)]
struct SeenIdents {
    tmdb: HashSet<String>,
    /// Per name key: whether it had a TMDB id, and its year.
    names: HashMap<String, HashSet<(bool, Option<i32>)>>,
}

impl SeenIdents {
    /// `true` when nothing before has the same identity; only then it is kept.
    fn first(&mut self, (name, tmdb, year): Ident) -> bool {
        let known = tmdb.as_ref().is_some_and(|id| self.tmdb.contains(id))
            || self.names.get(&name).is_some_and(|seen| {
                // Two TMDB ids decide alone; else the name does, with the years both have.
                seen.iter().any(|(has_id, y)| {
                    (!has_id || tmdb.is_none()) && (y.is_none() || year.is_none() || *y == year)
                })
            });
        if !known {
            self.names
                .entry(name)
                .or_default()
                .insert((tmdb.is_some(), year));
            self.tmdb.extend(tmdb);
        }
        !known
    }
}

/// A name key, the TMDB id when there is one, and a series' year when its folder carries one
/// (two remakes with the same title and different years are two series).
type Ident = (String, Option<String>, Option<i32>);

fn tmdb_of(r: &ItemRow) -> Option<String> {
    provider_no(r, engine_domain::Provider::Tmdb)
}

fn provider_no(r: &ItemRow, p: engine_domain::Provider) -> Option<String> {
    (r.provider_ids.iter())
        .find(|(x, _)| *x == p)
        .map(|(_, id)| id.clone())
}

/// The rule of [`SeenIdents`] for two identities, to test it against.
#[cfg(test)]
fn same_identity(a: &Ident, b: &Ident) -> bool {
    match (&a.1, &b.1) {
        (Some(x), Some(y)) => x == y,
        _ => a.0 == b.0 && (a.2.is_none() || b.2.is_none() || a.2 == b.2),
    }
}

/// What of the titles of a list is shown and so has to be read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shown {
    pictures: bool,
    state: bool,
}

impl Shown {
    pub(crate) fn of(q: &ItemQuery) -> Self {
        Shown {
            pictures: !q.no_pictures,
            state: !q.no_user_data,
        }
    }
}

impl TitleSeen {
    /// Reads the versions of the films among `rows`: two may be one only through a third, one with
    /// the TMDB number and one with the IMDb number of an entry that has both.
    pub(crate) fn note<'a>(
        &mut self,
        core: &Core,
        rows: impl IntoIterator<Item = &'a ItemRow>,
    ) -> Result<()> {
        let films: Vec<Id> = (rows.into_iter())
            .filter(|r| r.kind == ItemKind::Movie)
            .map(|r| r.id)
            .collect();
        if !films.is_empty() {
            self.versions.extend(core.r().items.versions_of(&films)?);
        }
        Ok(())
    }

    /// `true` the first time a title is seen, `false` for a duplicate.
    pub(crate) fn first(&mut self, core: &Core, r: &ItemRow) -> bool {
        if self.taken.contains(&r.id) {
            return false;
        }
        match r.kind {
            ItemKind::Series | ItemKind::Movie => {
                let year = if r.kind == ItemKind::Movie {
                    r.year
                } else {
                    None
                };
                let id = (
                    format!("{}|{year:?}", r.title.trim().to_lowercase()),
                    tmdb_of(r),
                    (r.kind == ItemKind::Series).then_some(r.year).flatten(),
                );
                let imdb = provider_no(r, engine_domain::Provider::Imdb)
                    .filter(|_| r.kind == ItemKind::Movie);
                let has_tmdb = id.1.is_some();
                // Two different TMDB ids are two films, whatever IMDb says.
                if let Some(other) = imdb.as_ref().and_then(|i| self.imdb.get(i))
                    && !(*other && has_tmdb)
                {
                    return false;
                }
                let first = self.seen.entry((r.kind, 0, 0)).or_default().first(id);
                if first && let Some(i) = imdb {
                    *self.imdb.entry(i).or_default() |= has_tmdb;
                }
                if first && let Some(others) = self.versions.get(&r.id) {
                    self.taken.extend(others);
                }
                first
            }
            ItemKind::Episode => {
                let (Some(season), Some(n)) = (r.parent_id, r.numbers) else {
                    return true;
                };
                let (Some(sn), Some(en)) = (n.season, n.episode) else {
                    return true;
                };
                let series = self
                    .series_of
                    .entry(season)
                    .or_insert_with(|| {
                        let series = core
                            .r()
                            .items
                            .by_id(season)
                            .ok()
                            .flatten()
                            .and_then(|s| s.parent_id)
                            .and_then(|id| core.r().items.by_id(id).ok().flatten())?;
                        Some((
                            format!("{}|None", series.title.trim().to_lowercase()),
                            tmdb_of(&series),
                            series.year,
                        ))
                    })
                    .clone();
                let Some(series) = series else { return true };
                self.seen.entry((r.kind, sn, en)).or_default().first(series)
            }
            _ => true,
        }
    }
}

/// Furthest episode offset `latest` reads.
const MAX_EPISODE_SCAN: u32 = 20_000;

impl Core {
    /// Keeps the pictures whose file is still there. A row can outlive its file (a cache that was
    /// emptied or moved, a database copied to another box); an `ImageTags` entry for it would answer
    /// 404 on every request. Rows stay in the database: the next metadata refresh replaces them, and
    /// a media share that is only offline comes back with its pictures.
    fn only_present(&self, mut rows: Vec<ImageRow>) -> Vec<ImageRow> {
        rows.retain(|i| self.picture_there(i));
        rows
    }

    /// A picture next to the media that was made small once is not looked for: its disk may sleep,
    /// and the scan takes the row away when the file is gone.
    fn picture_there(&self, i: &ImageRow) -> bool {
        let path = std::path::Path::new(&i.path);
        let ours = self.inner.image_dirs.iter().any(|d| path.starts_with(d));
        (!ours && self.image_service().is_some_and(|s| s.knows(path, &i.tag)))
            || std::fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

/// How a person stands to a title of the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleSight {
    Open,
    /// They might see it, but its files are not there.
    Gone,
    /// Another library, an age limit, a tag or a missing rating hides it.
    Closed,
}

/// The one rule about who may see a title, apart from whether it is there.
fn allowed(
    policy: &Policy,
    row: &ItemRow,
    tags: impl FnOnce() -> Vec<String>,
    lookup: impl FnMut(Id) -> Option<ItemRow>,
) -> bool {
    (!policy.is_limited() || policy.tags_allow(&tags()))
        && policy.can_see_inherited(row, || engine_domain::inherited_rating(row, lookup))
}

impl Core {
    pub(crate) fn visible(&self, s: &Session, row: &ItemRow) -> bool {
        row.missing_since.is_none()
            && allowed(
                &s.user.policy,
                row,
                || self.inherited_tags(row),
                |id| self.r().items.by_id(id).ok().flatten(),
            )
    }

    /// The rows [`Core::visible`] lets through, in two reads however many there are.
    pub(crate) fn only_visible(&self, s: &Session, mut rows: Vec<ItemRow>) -> Result<Vec<ItemRow>> {
        let policy = &s.user.policy;
        rows.retain(|r| r.missing_since.is_none());
        let marks = if policy.is_limited() && !rows.is_empty() {
            let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
            if policy.has_tag_rules() {
                self.r().items.inherited_tags_many(&ids)?
            } else {
                self.r().items.unread_marks_many(&ids)?
            }
        } else {
            HashMap::new()
        };
        // Only a row without a rating of its own takes the one above it.
        let bare: Vec<Id> = (rows.iter())
            .filter(|r| {
                r.parent_id.is_some()
                    && r.official_rating.as_deref().is_none_or(str::is_empty)
                    && (policy.parental_rating.is_some() || policy.hides_unrated(r.kind))
            })
            .map(|r| r.id)
            .collect();
        let above = if bare.is_empty() {
            HashMap::new()
        } else {
            self.r().items.ratings_above(&bare)?
        };
        rows.retain(|r| {
            (!policy.is_limited() || policy.tags_allow(marks.get(&r.id).map_or(&[], Vec::as_slice)))
                && policy.can_see_inherited(r, || above.get(&r.id).cloned())
        });
        Ok(rows)
    }

    /// [`Core::visible`] for many titles at once and for a person who is not signed in: a handful of
    /// reads, however many titles. An id nobody knows is left out; a failed read is an error, never
    /// "open".
    pub fn title_sights(&self, user: Id, ids: &[Id]) -> Result<HashMap<Id, TitleSight>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let user = self.r().users.get(user)?.ok_or(EngineError::NotFound)?;
        self.sights(&user.policy, ids)
    }

    /// Which of these titles the limits of the session hide from it. An id nobody knows is not among them.
    pub fn closed_to(&self, s: &Session, ids: &[Id]) -> Result<Vec<Id>> {
        let all = self.sights(&s.user.policy, ids)?.into_iter();
        let closed = all.filter(|(_, x)| *x == TitleSight::Closed);
        Ok(closed.map(|(id, _)| id).collect())
    }

    fn sights(&self, policy: &Policy, ids: &[Id]) -> Result<HashMap<Id, TitleSight>> {
        let r = self.r();
        let rows = r.items.by_ids(ids)?;
        // Season and series, for the inherited rating.
        let mut above: HashMap<Id, ItemRow> = HashMap::new();
        let mut next: Vec<Id> = rows.values().filter_map(|x| x.parent_id).collect();
        for _ in 0..2 {
            next.sort_unstable();
            next.dedup();
            next.retain(|id| !above.contains_key(id));
            let found = r.items.by_ids(&next)?;
            next = found.values().filter_map(|x| x.parent_id).collect();
            above.extend(found);
        }
        let tags = if policy.is_limited() {
            let own: Vec<Id> = rows.values().map(|x| x.id).collect();
            r.items.inherited_tags_many(&own)?
        } else {
            HashMap::new()
        };
        Ok(rows
            .iter()
            .map(|(id, row)| {
                let open = allowed(
                    policy,
                    row,
                    || tags.get(&row.id).cloned().unwrap_or_default(),
                    |id| above.get(&id).cloned(),
                );
                let sight = match (open, row.missing_since) {
                    (false, _) => TitleSight::Closed,
                    (true, Some(_)) => TitleSight::Gone,
                    (true, None) => TitleSight::Open,
                };
                (*id, sight)
            })
            .collect())
    }

    /// A visible item or `NotFound` (never `Forbidden`: SECURITY.md 2.13).
    /// The row of an item the session may see (for adapters that need its files).
    pub fn item_row(&self, s: &Session, id: Id) -> Result<ItemRow> {
        self.visible_row(s, id)
    }

    pub(crate) fn visible_row(&self, s: &Session, id: Id) -> Result<ItemRow> {
        let row = self.r().items.by_id(id)?.ok_or(EngineError::NotFound)?;
        if self.visible(s, &row) {
            self.with_versions(s, row)
        } else {
            Err(EngineError::NotFound)
        }
    }

    fn with_versions(&self, s: &Session, row: ItemRow) -> Result<ItemRow> {
        let mut one = [row];
        self.add_versions(s, &mut one, None)?;
        let [row] = one;
        Ok(row)
    }

    /// Two entries of one library with the same number at TMDB or IMDb are one film in two versions
    /// ("Film (2009)" and "Film (2009) 4K"): each row gets the files of the others the person may
    /// see. Only read together, `FileRow::item_id` still says whose a file is. A film in parts stays
    /// by itself: its files are no versions. `read`: the versions of these films, when the caller
    /// has them already.
    fn add_versions(
        &self,
        s: &Session,
        rows: &mut [ItemRow],
        read: Option<&HashMap<Id, Vec<Id>>>,
    ) -> Result<()> {
        let films: Vec<Id> = rows
            .iter()
            .filter(|r| r.kind == ItemKind::Movie && !in_parts(r))
            .map(|r| r.id)
            .collect();
        if films.is_empty() {
            return Ok(());
        }
        let of: HashMap<Id, Vec<Id>> = match read {
            Some(of) => (films.iter())
                .filter_map(|id| Some((*id, of.get(id)?.clone())))
                .collect(),
            None => self.r().items.versions_of(&films)?,
        };
        if of.is_empty() {
            return Ok(());
        }
        let mut ids: Vec<Id> = of.values().flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let mut found = self.r().items.by_ids(&ids)?;
        found.retain(|_, r| !in_parts(r) && self.visible(s, r));
        for row in rows.iter_mut() {
            for other in of.get(&row.id).into_iter().flatten() {
                let Some(other) = found.get(other) else {
                    continue;
                };
                for f in &other.files {
                    if !row.files.iter().any(|x| x.id == f.id) {
                        row.files.push(f.clone());
                    }
                }
            }
        }
        Ok(())
    }

    /// `ids` with every film once: a second version is left out, one that is gone is stood in for by
    /// a version that is there.
    fn one_per_film(&self, s: &Session, ids: Vec<Id>) -> Result<Vec<Id>> {
        let of = self.r().items.versions_of(&ids)?;
        if of.is_empty() {
            return Ok(ids);
        }
        let mut near: Vec<Id> = of.values().flatten().chain(of.keys()).copied().collect();
        near.sort_unstable();
        near.dedup();
        let rows = self.r().items.by_ids(&near)?;
        let here = |id: &Id| rows.get(id).is_some_and(|r| self.visible(s, r));
        let mut out: Vec<Id> = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(others) = of.get(&id) else {
                out.push(id);
                continue;
            };
            if out.contains(&id) || others.iter().any(|o| out.contains(o)) {
                continue;
            }
            let shown = if here(&id) {
                id
            } else {
                others.iter().copied().find(here).unwrap_or(id)
            };
            out.push(shown);
        }
        Ok(out)
    }

    /// `ids` and the other versions of the films among them.
    pub(crate) fn with_other_versions(&self, ids: &[Id]) -> Result<Vec<Id>> {
        let mut out = ids.to_vec();
        out.extend(self.r().items.versions_of(ids)?.into_values().flatten());
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// The row an id of a client names: the item, or the film whose part file has this id (see
    /// [`ItemView::as_part`]). Every other file id names nothing.
    pub(crate) fn row_or_film(&self, id: Id) -> Result<Option<ItemRow>> {
        if let Some(row) = self.r().items.by_id(id)? {
            return Ok(Some(row));
        }
        let Some(item) = self.r().files.get(id)?.and_then(|f| f.item_id) else {
            return Ok(None);
        };
        Ok(self.r().items.by_id(item)?.filter(|row| {
            is_multipart(row)
                && row.files.iter().any(|f| {
                    f.id == id && f.missing_since.is_none() && f.unreadable_since.is_none()
                })
        }))
    }

    /// [`Core::visible_row`] that also takes the id of a part of a film. Only for reading and for
    /// the person's own data: what changes an item takes the item's id.
    pub(crate) fn visible_film(&self, s: &Session, id: Id) -> Result<ItemRow> {
        let row = self
            .row_or_film(id)?
            .filter(|row| self.visible(s, row))
            .ok_or(EngineError::NotFound)?;
        self.with_versions(s, row)
    }

    /// A place a player reports in one file, as the place in the whole film: `item` may be the id
    /// of a part, or `media_source` may name one. Everything else comes back unchanged. A start
    /// without a place is the start of its part.
    pub fn whole_film(
        &self,
        item: Id,
        media_source: Option<Id>,
        position_ms: Option<i64>,
        start: bool,
    ) -> Result<(Id, Option<i64>)> {
        let Some(row) = self.row_or_film(item)? else {
            return Ok((item, position_ms));
        };
        if row.id == item && media_source.is_none_or(|m| m == item) {
            return Ok((row.id, position_ms));
        }
        // `item` is a part, or an id the film had before: then the source names the part.
        let parts = self.parts_of(&row)?;
        let named = |id: Id| parts.iter().find(|p| p.file_id == id);
        let Some(part) = named(item).or_else(|| media_source.and_then(named)) else {
            return Ok((row.id, position_ms));
        };
        let end = if part.duration_ms > 0 {
            part.duration_ms
        } else {
            i64::MAX
        };
        let place = match position_ms {
            Some(p) => Some(part.offset_ms.saturating_add(p.clamp(0, end))),
            None if start && part.offset_ms > 0 => Some(part.offset_ms),
            None => None,
        };
        Ok((row.id, place))
    }

    /// Like `visible_rows` but without dropping hidden rows by item, so a page's length shows
    /// whether more pages follow; the caller filters.
    fn query_rows_for(&self, s: &Session, mut q: ItemQuery) -> Result<Vec<ItemRow>> {
        q.user = Some(s.user.id);
        q.visibility = self.sight(s);
        Ok(self.query_rows(q)?.items)
    }

    /// The one door to the item table for everything a user can see (lists, search, counts,
    /// resume, mark-played): items marked missing never show up here. Only the scanner and the
    /// metadata jobs read the raw repo, because they must find missing items to revive them.
    pub(crate) fn query_rows(&self, mut q: ItemQuery) -> Result<Page<ItemRow>> {
        q.hide_missing = true;
        if q.is_resumable.is_some() || q.is_played.is_some() {
            q.filter.watched_again_since = Some(self.now() - WATCHED_AGAIN_MS);
        }
        self.r().items.query(&q)
    }

    /// `/Items`: the query is narrowed to the user's libraries here. `query.parent` may be a
    /// library id (a "view"): then it becomes the library filter and, when not recursive and no
    /// kinds are given, the top-level kinds of that library.
    pub fn items(&self, s: &Session, query: ItemQuery) -> Result<Page<ItemView>> {
        self.items_ex(s, query, false)
    }

    /// `/Genres`: the distinct genre names of the items the query selects (the user's visible
    /// items; no kinds given means movies and series), A to Z. `start`/`limit` page the names.
    pub fn genres(&self, s: &Session, query: ItemQuery) -> Result<Page<String>> {
        let (start, limit) = (query.start as usize, query.limit as usize);
        let all = self.genre_counts(s, query)?;
        let total = all.len() as u64;
        let items: Vec<String> = all
            .into_iter()
            .skip(start)
            .take(limit)
            .map(|(n, _)| n)
            .collect();
        Ok(Page {
            items,
            total: Some(total),
            start: start as u32,
        })
    }

    /// `query` as the music browse reads it: the user's visibility, a library id as `parent`
    /// turned into the library filter, all tracks below. `None` when the user may not see that
    /// library.
    fn music_scope(&self, s: &Session, mut query: ItemQuery) -> Option<ItemQuery> {
        if let Some(p) = query.parent
            && let Ok(lib) = self.r().libraries.get(p)
        {
            query.parent = None;
            query.library = Some(lib.id);
        }
        if query
            .library
            .is_some_and(|l| !s.user.policy.can_see_library(l))
        {
            return None;
        }
        query.visibility = self.sight(s);
        query.user = Some(s.user.id);
        query.hide_missing = true;
        query.recursive = true;
        query.genres = Vec::new();
        query.sort = Vec::new();
        query.search = None;
        query.ids = Vec::new();
        query.start = 0;
        query.limit = ItemQuery::MAX_LIMIT;
        Some(query)
    }

    /// Every visible album artist of the scope as `(key, id, title)`, read in pages until the
    /// last one (no cap).
    fn real_artist_index(
        &self,
        s: &Session,
        query: &ItemQuery,
    ) -> Result<Vec<(String, Id, String)>> {
        let mut out = Vec::new();
        let mut q = query.clone();
        q.kinds = vec![ItemKind::Artist];
        q.skip_total = true;
        loop {
            let page = self.query_rows(q.clone())?;
            let n = page.items.len();
            for r in self.only_visible(s, page.items)? {
                out.push((crate::artist_key(&r.title), r.id, r.title));
            }
            if n < ItemQuery::MAX_LIMIT as usize {
                break;
            }
            q.start += ItemQuery::MAX_LIMIT;
        }
        Ok(out)
    }

    /// The people named in the artist tags of the tracks of the selection, split at `;` and a
    /// feat./ft./featuring guest clause (`swiftly_naming::split_artist_names`), once per
    /// name (NFC, case-insensitive), A to Z. Album artists are in it too.
    /// One bounded read of the distinct tags, never one per track.
    pub fn track_artist_names(
        &self,
        s: &Session,
        query: ItemQuery,
    ) -> Result<Vec<(String, String)>> {
        self.names_by(s, query, crate::artist_key)
    }

    /// Every way the names are written that has an id of its own, for who an id made of a name is.
    pub fn track_artist_spellings(&self, s: &Session, query: ItemQuery) -> Result<Vec<String>> {
        let all = self.names_by(s, query, crate::artist_id_key)?;
        Ok(all.into_iter().map(|(_, n)| n).collect())
    }

    fn names_by(
        &self,
        s: &Session,
        query: ItemQuery,
        key: fn(&str) -> String,
    ) -> Result<Vec<(String, String)>> {
        let Some(mut q) = self.music_scope(s, query) else {
            return Ok(Vec::new());
        };
        q.kinds = vec![ItemKind::Track];
        let mut names: std::collections::BTreeMap<String, String> = Default::default();
        for tag in self.r().items.track_artist_tags(&q)? {
            for n in swiftly_naming::split_artist_names(&tag) {
                let k = key(&n);
                names
                    .entry(k)
                    .and_modify(|old| {
                        if n < *old {
                            old.clone_from(&n);
                        }
                    })
                    .or_insert(n);
            }
        }
        Ok(names.into_iter().collect())
    }

    /// The performing artists: people named in the artist tag of tracks of the selection who are
    /// no album artist (a guest, a compilation track): they have no item of their own, A to Z,
    /// once per name. A guest who is also an album artist elsewhere is that album artist, not a
    /// second page.
    pub fn performing_artists(&self, s: &Session, query: ItemQuery) -> Result<Vec<String>> {
        let Some(scope) = self.music_scope(s, query.clone()) else {
            return Ok(Vec::new());
        };
        let real: HashSet<String> = self
            .real_artist_index(s, &scope)?
            .into_iter()
            .map(|r| r.0)
            .collect();
        Ok(self
            .track_artist_names(s, query)?
            .into_iter()
            .filter(|(k, _)| !real.contains(k))
            .map(|(_, n)| n)
            .collect())
    }

    /// People named only on songs whose name contains `text` (any case, accents ignored), each with
    /// one of those songs, A to Z. Read from the songs the search index finds, never from every tag.
    pub fn guests_matching(
        &self,
        s: &Session,
        text: &str,
        limit: usize,
    ) -> Result<Vec<(String, ItemView)>> {
        let want = engine_domain::fold_name(text.trim());
        if want.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let songs = self.items_ex(
            s,
            ItemQuery {
                kinds: vec![ItemKind::Track],
                recursive: true,
                search: Some(text.trim().to_owned()),
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            },
            false,
        )?;
        let mut found: std::collections::BTreeMap<String, (String, ItemView)> = Default::default();
        for v in songs.items {
            let tag = v.music.as_ref().and_then(|m| m.track_artist.clone());
            for n in tag
                .iter()
                .flat_map(|t| swiftly_naming::split_artist_names(t))
            {
                if engine_domain::fold_name(&n).contains(&want) {
                    found
                        .entry(crate::artist_key(&n))
                        .or_insert_with(|| (n, v.clone()));
                }
            }
        }
        if found.is_empty() {
            return Ok(Vec::new());
        }
        // Somebody with albums under that name is found as the album artist already.
        if let Some(scope) = self.music_scope(s, ItemQuery::default()) {
            for (key, _, _) in self.real_artist_index(s, &scope)? {
                found.remove(&key);
            }
        }
        Ok(found.into_values().take(limit).collect())
    }

    /// The album artists of the user's libraries that go by `name`, whatever the case.
    fn artists_named(&self, s: &Session, name: &str) -> Result<Vec<ItemView>> {
        let Some(scope) = self.music_scope(s, ItemQuery::default()) else {
            return Ok(Vec::new());
        };
        let key = crate::artist_key(name);
        let all = self.real_artist_index(s, &scope)?.into_iter();
        all.filter(|r| r.0 == key)
            .map(|(_, id, _)| self.item(s, id))
            .collect()
    }

    /// The album artist of the user's libraries that goes by `name`, see [`one_artist_named`].
    pub fn real_artist_named(&self, s: &Session, name: &str) -> Result<Option<ItemView>> {
        Ok(one_artist_named(self.artists_named(s, name)?, name))
    }

    /// One page of `/Artists`: album artists and performing artists together, A to Z by name
    /// (`desc` reverses). With a `term` only the names it means, the closest first unless `sorted`.
    /// Returns the page, the exact number of
    /// artists and whether any performing artist is among them. Reads the distinct artist tags
    /// (one statement) and the artist rows, never a row per track and no cap.
    pub fn artists_page(
        &self,
        s: &Session,
        query: ItemQuery,
        term: Option<&str>,
        sorted: bool,
        desc: bool,
    ) -> Result<(Vec<ArtistSlot>, u64, bool)> {
        let (start, limit) = (query.start as usize, query.limit as usize);
        let Some(scope) = self.music_scope(s, query.clone()) else {
            return Ok((Vec::new(), 0, false));
        };
        let real = self.real_artist_index(s, &scope)?;
        let known: HashSet<&String> = real.iter().map(|r| &r.0).collect();
        let mut names: Vec<(Option<Id>, String)> =
            real.iter().map(|r| (Some(r.1), r.2.clone())).collect();
        names.extend(
            self.track_artist_names(s, query)?
                .into_iter()
                .filter(|(k, _)| !known.contains(k))
                .map(|(_, n)| (None, n)),
        );
        let search = term.map(engine_domain::search_text::TitleSearch::new);
        // How close each name is; without a term all of them the same.
        let meant = |typos: bool| -> Vec<(u32, String, Option<Id>, String)> {
            names
                .iter()
                .filter_map(|(id, n)| {
                    let near = match &search {
                        Some(t) => t.name(n, typos)?,
                        None => 0,
                    };
                    let near = if sorted { 0 } else { near };
                    Some((near, n.to_lowercase(), *id, n.clone()))
                })
                .collect()
        };
        let mut all = meant(false);
        if all.is_empty()
            && let Some(t) = term
            && self.may_guess(s, &[ItemKind::Artist], t)?
        {
            all = meant(true);
        }
        let has_guests = all.iter().any(|a| a.2.is_none());
        all.sort_by(|x, y| (x.0, &x.1).cmp(&(y.0, &y.1)));
        if desc {
            all.reverse();
        }
        let total = all.len() as u64;
        let page: Vec<_> = all.into_iter().skip(start).take(limit).collect();
        let ids: Vec<Id> = page.iter().filter_map(|p| p.2).collect();
        let mut views: HashMap<Id, ItemView> = HashMap::new();
        for chunk in ids.chunks(100) {
            let got = self.items_ex(
                s,
                ItemQuery {
                    ids: chunk.to_vec(),
                    limit: chunk.len() as u32,
                    ..ItemQuery::default()
                },
                false,
            )?;
            views.extend(got.items.into_iter().map(|v| (v.row.id, v)));
        }
        let slots = page
            .into_iter()
            .filter_map(|(_, _, id, name)| match id {
                Some(id) => views.remove(&id).map(|v| ArtistSlot::Real(Box::new(v))),
                None => Some(ArtistSlot::Guest(name)),
            })
            .collect();
        Ok((slots, total, has_guests))
    }

    /// The music genres of the tracks the query selects with their number of tracks and albums, A
    /// to Z, in one read. `None` when the store cannot count them.
    pub fn music_genre_counts(
        &self,
        s: &Session,
        query: ItemQuery,
    ) -> Result<Option<Vec<(String, u64, u64)>>> {
        let Some(q) = self.music_scope(s, query) else {
            return Ok(Some(Vec::new()));
        };
        let Some(rows) = self.r().items.track_genres(&q)? else {
            return Ok(None);
        };
        let lang = self.genre_language();
        let mut names: std::collections::BTreeMap<String, (String, u64, u64)> = Default::default();
        for (stored, songs, albums) in rows {
            for g in engine_domain::canonical_genres(&[stored], &lang) {
                let e = names.entry(g.to_lowercase()).or_insert((g, 0, 0));
                e.1 += songs;
                e.2 += albums;
            }
        }
        Ok(Some(names.into_values().collect()))
    }

    /// The genres of `genres()` with how many selected items carry each, A to Z.
    pub fn genre_counts(&self, s: &Session, mut query: ItemQuery) -> Result<Vec<(String, u64)>> {
        if query.kinds == [ItemKind::Track]
            && query.search.is_none()
            && query.ids.is_empty()
            && self.inner.meta.is_some()
            && let Some(all) = self.music_genre_counts(s, query.clone())?
        {
            return Ok(all.into_iter().map(|(g, songs, _)| (g, songs)).collect());
        }
        query.start = 0;
        query.limit = ItemQuery::MAX_LIMIT;
        query.recursive = true;
        query.genres = Vec::new();
        query.sort = Vec::new();
        if query.kinds.is_empty() {
            query.kinds = vec![ItemKind::Movie, ItemKind::Series];
        }
        let lang = self.genre_language();
        let mut names: std::collections::BTreeMap<String, (String, u64)> = Default::default();
        let films = |k: &ItemKind| matches!(k, ItemKind::Movie | ItemKind::Series);
        if let Some(meta) = &self.inner.meta
            && query.kinds.iter().all(films)
        {
            // A film or a series has only genres of its own: nothing else of it is read.
            query.no_files = true;
            let most = 20 * ItemQuery::MAX_LIMIT as usize;
            let (rows, _, _) = self.scoped(|| self.listed_rows(s, query, Some(most)))?;
            let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
            // Most titles share their genres with many others: each set is worked out once.
            let all = meta.values_many(&ids, "genre")?;
            let mut times: HashMap<&[String], u64> = HashMap::new();
            let mut sets: Vec<&[String]> = Vec::new();
            for own in ids.iter().filter_map(|id| all.get(id)) {
                let n = times.entry(own).or_default();
                if *n == 0 {
                    sets.push(own);
                }
                *n += 1;
            }
            for own in sets {
                let n = times[own];
                let mut seen = std::collections::BTreeSet::new();
                for g in engine_domain::canonical_genres(own, &lang) {
                    let key = g.to_lowercase();
                    if seen.insert(key.clone()) {
                        names.entry(key).or_insert((g, 0)).1 += n;
                    }
                }
            }
        } else if self.inner.meta.is_some() {
            // Bounded: at most 20 pages of rows are read for one request.
            for page_no in 0..20u32 {
                let mut q = query.clone();
                q.start = page_no * ItemQuery::MAX_LIMIT;
                let page = self.items_ex(s, q, false)?;
                let n = page.items.len();
                for v in &page.items {
                    // `v.genres` are the effective genres (a track inherits its album's).
                    let mut seen = std::collections::BTreeSet::new();
                    for g in engine_domain::canonical_genres(&v.genres, &lang) {
                        let key = g.to_lowercase();
                        if seen.insert(key.clone()) {
                            names.entry(key).or_insert((g, 0)).1 += 1;
                        }
                    }
                }
                if n < ItemQuery::MAX_LIMIT as usize {
                    break;
                }
            }
        }
        Ok(names.into_values().collect())
    }

    /// Like [`Core::items`]; `with_sources` also loads the media sources (`Fields=MediaSources`).
    pub fn items_ex(
        &self,
        s: &Session,
        query: ItemQuery,
        with_sources: bool,
    ) -> Result<Page<ItemView>> {
        self.scoped(|| self.items_in_scope(s, query, with_sources, None))
    }

    /// Like [`Core::items_ex`] for a request without a limit: every row from `start` on.
    pub fn items_unpaged(
        &self,
        s: &Session,
        query: ItemQuery,
        with_sources: bool,
    ) -> Result<Page<ItemView>> {
        self.scoped(|| self.items_in_scope(s, query, with_sources, Some(UNPAGED_MAX)))
    }

    fn items_in_scope(
        &self,
        s: &Session,
        query: ItemQuery,
        with_sources: bool,
        whole: Option<usize>,
    ) -> Result<Page<ItemView>> {
        let shown = Shown::of(&query);
        let (rows, total, start) = self.listed_rows(s, query, whole)?;
        let mut items = Vec::with_capacity(rows.len());
        let mut rows = rows.into_iter().peekable();
        while rows.peek().is_some() {
            let chunk = rows.by_ref().take(ItemQuery::MAX_LIMIT as usize).collect();
            items.extend(self.enrich_for(s, chunk, with_sources, shown)?);
        }
        Ok(Page {
            items,
            total,
            start,
        })
    }

    /// [`Core::items_ex`] for a page of more than [`ItemQuery::MAX_LIMIT`] titles: an app that
    /// pages by 1500 goes on 1500 further, so a page cut short would leave a gap.
    pub fn items_long(
        &self,
        s: &Session,
        query: ItemQuery,
        with_sources: bool,
    ) -> Result<Page<ItemView>> {
        let most = (query.limit as usize).min(UNPAGED_MAX);
        self.scoped(|| self.items_in_scope(s, query, with_sources, Some(most)))
    }

    /// The titles of these kinds a search means that the user may see, the closest first, at most
    /// `limit`. `typos`: also what is spelled a little differently.
    pub fn find_titles(
        &self,
        s: &Session,
        kinds: &[ItemKind],
        search: &engine_domain::search_text::TitleSearch,
        typos: bool,
        limit: usize,
        with_sources: bool,
    ) -> Result<Vec<ItemView>> {
        self.scoped(|| {
            let mut hits: Vec<(u32, String, Id)> = self
                .r()
                .items
                .titles_like(kinds, &search.scope(typos))?
                .into_iter()
                .filter_map(|t| Some((search.closeness(&t, typos)?, t.sort_title, t.id)))
                .collect();
            hits.sort_unstable();
            // Only what is shown is read whole, and only through the list that knows who may see
            // what.
            let mut seen = TitleSeen::default();
            let mut kept: Vec<ItemRow> = Vec::new();
            let mut hits = hits.into_iter().map(|h| h.2).peekable();
            let mut many = limit.saturating_mul(2).clamp(20, 100);
            while kept.len() < limit && hits.peek().is_some() {
                let ids: Vec<Id> = hits.by_ref().take(many).collect();
                let (rows, _, _) = self.listed_rows(
                    s,
                    ItemQuery {
                        ids: ids.clone(),
                        kinds: kinds.to_vec(),
                        recursive: true,
                        limit: ItemQuery::MAX_LIMIT,
                        skip_total: true,
                        ..ItemQuery::default()
                    },
                    None,
                )?;
                seen.note(self, &rows)?;
                let mut rows: HashMap<Id, ItemRow> = rows.into_iter().map(|r| (r.id, r)).collect();
                for id in ids {
                    if let Some(row) = rows.remove(&id)
                        && seen.first(self, &row)
                    {
                        kept.push(row);
                    }
                }
                // Somebody who may see little is not asked for in small steps.
                many = 500;
            }
            kept.truncate(limit);
            self.enrich(s, kept, with_sources)
        })
    }

    /// Title and sort title of what [`Core::items`] lists, in its order and without a limit (at most
    /// `most`): the letters at the side of a list need nothing else of a title.
    pub fn listed_titles(
        &self,
        s: &Session,
        mut query: ItemQuery,
        most: usize,
    ) -> Result<Vec<(String, String)>> {
        query.start = 0;
        query.no_files = true;
        let (rows, _, _) = self.scoped(|| self.listed_rows(s, query, Some(UNPAGED_MAX)))?;
        Ok(rows
            .into_iter()
            .take(most)
            .map(|r| (r.title, r.sort_title))
            .collect())
    }

    /// The rows of a list with its total and start.
    pub(crate) fn listed_rows(
        &self,
        s: &Session,
        query: ItemQuery,
        whole: Option<usize>,
    ) -> Result<(Vec<ItemRow>, Option<u64>, u32)> {
        let start = query.start;
        let Some(query) = self.narrowed(s, query) else {
            return Ok((Vec::new(), Some(0), start));
        };
        // One title that exists twice (two libraries, or two folders of one library) shows once,
        // in every list: home rows, genre rows, libraries. The list is read in chunks, in the
        // requested order, until the page is full, so `start` and `total` stay right.
        let no_files = query.no_files;
        let merge = query.ids.is_empty()
            && query.filter.among.is_none()
            && query.parent.is_none()
            && query
                .kinds
                .iter()
                .any(|k| matches!(k, ItemKind::Series | ItemKind::Movie | ItemKind::Episode));
        Ok(if merge || whole.is_some() {
            let want = whole.unwrap_or(query.limit as usize);
            // Only a list that leaves doubles out has to be read from its beginning.
            let first = if merge { 0 } else { start };
            let need = want.saturating_add((start - first) as usize);
            let mut seen = TitleSeen::default();
            let mut kept: Vec<ItemRow> = Vec::new();
            let (mut dropped, mut offset, mut read) = (0u64, first, 0usize);
            let mut total: Option<u64> = None;
            loop {
                let mut q = query.clone();
                q.start = offset;
                // Every row counts where none is left out: no more than is wanted.
                q.limit = if merge {
                    // The files are read at the end, for what is shown.
                    q.no_files = true;
                    u32::try_from(need - kept.len())
                        .unwrap_or(ItemQuery::MAX_BARE)
                        .clamp(ItemQuery::MAX_LIMIT, ItemQuery::MAX_BARE)
                } else {
                    let most = query.most();
                    u32::try_from(need - read).map_or(most, |n| n.min(most))
                };
                let asked = q.limit as usize;
                // The count is the same for every chunk: only the first one asks for it.
                q.skip_total = offset > first;
                let page = self.query_rows(q)?;
                if offset == first {
                    total = page.total;
                }
                let n = page.items.len();
                if merge {
                    seen.note(self, &page.items)?;
                }
                for r in self.only_visible(s, page.items)? {
                    if !merge || seen.first(self, &r) {
                        kept.push(r);
                    } else {
                        dropped += 1;
                    }
                }
                offset = offset.saturating_add(u32::try_from(n).unwrap_or(0));
                read += n;
                if n < asked || if merge { kept.len() } else { read } >= need {
                    break;
                }
            }
            let mut rows: Vec<ItemRow> = kept.into_iter().skip((start - first) as usize).collect();
            let all = total.unwrap_or(0);
            if whole == Some(UNPAGED_MAX) && all > u64::from(start) + UNPAGED_MAX as u64 {
                tracing::warn!(rows = all, "list without a limit cut short");
            }
            rows.truncate(want);
            if merge && !no_files {
                self.r().items.fill_files(&mut rows)?;
            }
            (rows, total.map(|t| t.saturating_sub(dropped)), start)
        } else {
            let page = self.query_rows(query)?;
            (self.only_visible(s, page.items)?, page.total, page.start)
        })
    }

    /// The seed of a random list. Its first page draws a new one; the following pages of the same
    /// `list` on the same device get it again, so they neither repeat nor miss a title. In memory
    /// only: after a restart the next page starts a new order.
    pub fn shuffle_seed(&self, s: &Session, list: &str, first_page: bool) -> u64 {
        let key = (s.device.id, blake3::hash(list.as_bytes()));
        let mut seeds = self
            .inner
            .shuffle_seeds
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if !first_page && let Some(seed) = seeds.get(&key) {
            return *seed;
        }
        if seeds.len() >= SHUFFLES_KEPT {
            seeds.clear();
        }
        let seed = rand::random();
        seeds.insert(key, seed);
        seed
    }

    /// `AdjacentTo`: the item before `id`, the item itself and the one after it, where it stands:
    /// an episode in its whole series, anything else among the items of its parent (or library).
    /// Empty when the person may not see it.
    pub fn adjacent_ids(&self, s: &Session, id: Id) -> Result<Vec<Id>> {
        let Ok(row) = self.visible_row(s, id) else {
            return Ok(Vec::new());
        };
        let series = match (row.kind, row.parent_id) {
            (ItemKind::Episode, Some(p)) => {
                let up = self.visible_row(s, p)?;
                Some(up.parent_id.unwrap_or(up.id))
            }
            _ => None,
        };
        let rows = match series {
            Some(series) => self.episode_rows(s, series, None)?,
            None => self.all_visible_rows(
                s,
                ItemQuery {
                    parent: row.parent_id,
                    library: Some(row.library_id),
                    kinds: vec![row.kind],
                    ..ItemQuery::default()
                },
            )?,
        };
        Ok(neighbours(rows, |r| r.id == row.id)
            .into_iter()
            .map(|r| r.id)
            .collect())
    }

    /// The query a person's list really runs: a library as parent becomes the library filter, and
    /// their visibility applies. `None` when they may not see that library.
    fn narrowed(&self, s: &Session, mut query: ItemQuery) -> Option<ItemQuery> {
        query.user = Some(s.user.id);
        query.limit = query.limit.min(ItemQuery::MAX_LIMIT);
        // A genre filter finds every stored spelling of the genre (Sci-Fi, Science Fiction, ...).
        query.genres = query
            .genres
            .iter()
            .flat_map(|g| engine_domain::genre_spellings(g))
            .collect();
        if let Some(p) = query.parent
            && let Ok(lib) = self.r().libraries.get(p)
        {
            query.parent = None;
            query.library = Some(lib.id);
            if !query.recursive && query.kinds.is_empty() {
                query.kinds = top_level_kinds(lib.kind);
            }
        }
        if let Some(l) = query.library
            && !s.user.policy.can_see_library(l)
        {
            return None;
        }
        // The DB applies the user's visibility, so `total` is exact. Explicit `ids` still get the
        // per-row `can_see` check (defence in depth).
        query.visibility = self.sight(s);
        Some(query)
    }

    /// Distinct years or tags of the visible items the query selects.
    pub fn distinct(
        &self,
        s: &Session,
        query: ItemQuery,
        what: engine_domain::Distinct,
    ) -> Result<Vec<String>> {
        let Some(mut query) = self.narrowed(s, query) else {
            return Ok(Vec::new());
        };
        query.hide_missing = true;
        self.r().items.distinct(&query, what)
    }

    pub fn item(&self, s: &Session, id: Id) -> Result<ItemView> {
        let row = self.visible_film(s, id)?;
        let mut v = self.enrich(s, vec![row], true)?;
        v.pop().ok_or(EngineError::NotFound)
    }

    /// The members of a collection the user may see (box set page). `NotFound` when the id is
    /// no visible collection.
    pub fn collection_items(
        &self,
        s: &Session,
        collection: Id,
        start: u32,
        limit: u32,
    ) -> Result<Page<ItemView>> {
        let row = self.visible_row(s, collection)?;
        if row.kind != ItemKind::Collection {
            return Err(EngineError::NotFound);
        }
        let ids = match &self.inner.meta {
            Some(m) => self.one_per_film(s, m.collection_members(collection)?)?,
            None => Vec::new(),
        };
        self.items(
            s,
            ItemQuery {
                start,
                limit,
                ..Self::titles_among(ids)
            },
        )
    }

    /// The member ids of `id` when it is a collection (box set) the user may see; `None` for any
    /// other item. The Jellyfin `ParentId` of a box set answers with these.
    pub fn collection_member_ids(&self, s: &Session, id: Id) -> Result<Option<Vec<Id>>> {
        let Ok(row) = self.visible_row(s, id) else {
            return Ok(None);
        };
        if row.kind != ItemKind::Collection {
            return Ok(None);
        }
        match &self.inner.meta {
            Some(m) => Ok(Some(self.one_per_film(s, m.collection_members(id)?)?)),
            None => Ok(Some(Vec::new())),
        }
    }

    /// A person with the movies and series they are credited on (only what the user can see).
    pub fn person(&self, s: &Session, id: Id) -> Result<(engine_domain::PersonRow, Vec<ItemView>)> {
        let m = self.inner.meta.as_ref().ok_or(EngineError::NotFound)?;
        let person = m.person(id)?.ok_or(EngineError::NotFound)?;
        let ids = self.one_per_film(s, m.person_items(id)?)?;
        let page = self.items_unpaged(s, Self::titles_among(ids), false)?;
        Ok((person, page.items))
    }

    /// The movies, series and videos among `ids`, A to Z.
    pub(crate) fn titles_among(ids: Vec<Id>) -> ItemQuery {
        ItemQuery {
            kinds: vec![ItemKind::Movie, ItemKind::Series, ItemKind::Video],
            sort: vec![(SortField::SortName, SortOrder::Ascending)],
            filter: engine_domain::ItemFilter {
                among: Some(ids),
                ..engine_domain::ItemFilter::default()
            },
            ..ItemQuery::default()
        }
    }

    /// Titles like `id` (the item page's "similar titles"): same kind, shared genres, tags,
    /// studios, cast and crew, close year, and for music also the same sound; only what the user may see, one copy per title, best
    /// first, at most `limit`. `NotFound` when the item is not visible.
    pub fn similar(&self, s: &Session, id: Id, limit: u32) -> Result<Vec<ItemView>> {
        let me = self.visible_film(s, id)?;
        let limit = limit.clamp(1, 50) as usize;
        let ids = self
            .r()
            .items
            .similar(me.id, &self.sight(s), (limit * 3) as u32)?;
        let ids = self.with_sound_neighbours(me.kind, me.id, ids, limit * 3);
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let q = ItemQuery {
            ids: ids.clone(),
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        let mut by_id: HashMap<Id, ItemView> = self
            .items(s, q)?
            .items
            .into_iter()
            .map(|v| (v.row.id, v))
            .collect();
        let mut seen = TitleSeen::default();
        let mut out = Vec::new();
        for id in ids {
            let Some(v) = by_id.remove(&id) else { continue };
            if seen.first(self, &v.row) {
                out.push(v);
                if out.len() == limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Artists like `id`, best first: what [`Core::similar`] finds (the answer Jellyfin apps get),
    /// then the neighbours of the library (`music_related_artists`: shared genres of their songs,
    /// played together). Only artists the person may see and that have an album, each once.
    pub fn similar_artists(&self, s: &Session, id: Id, limit: usize) -> Result<Vec<ItemView>> {
        let me = self.visible_row(s, id)?;
        if me.kind != ItemKind::Artist {
            return Err(EngineError::NotFound);
        }
        let mut views = self.similar(s, id, 50)?;
        let mut near: Vec<(Id, f32)> = self.music_related_artists(&[id]).into_iter().collect();
        near.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        if !near.is_empty() {
            let q = ItemQuery {
                ids: near.iter().map(|n| n.0).collect(),
                own_ids: true,
                kinds: vec![ItemKind::Artist],
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            };
            let mut by_id: HashMap<Id, ItemView> = self
                .items_ex(s, q, false)?
                .items
                .into_iter()
                .map(|v| (v.row.id, v))
                .collect();
            views.extend(near.iter().filter_map(|n| by_id.remove(&n.0)));
        }
        let mut seen = vec![me];
        views.retain(|v| {
            let new = v.counts.unwrap_or_default().children > 0
                && !seen.iter().any(|o| same_artist(o, &v.row));
            if new {
                seen.push(v.row.clone());
            }
            new
        });
        views.truncate(limit);
        Ok(views)
    }

    /// The albums of others on which a song names the artist `id`, newest first (without a year
    /// last), at most `limit`. Only what the person may see.
    pub fn appears_on(&self, s: &Session, id: Id, limit: usize) -> Result<Vec<ItemView>> {
        let me = self.visible_row(s, id)?;
        if me.kind != ItemKind::Artist {
            return Err(EngineError::NotFound);
        }
        let Some(mut scope) = self.music_scope(s, ItemQuery::default()) else {
            return Ok(Vec::new());
        };
        // The index holds the tag of every song that names somebody besides its album artist. It
        // knows no name under three letters: then every tag is read.
        if engine_domain::fold_name(&me.title).chars().count() >= 3 {
            scope.search = Some(me.title.clone());
        }
        let key = crate::artist_key(&me.title);
        // With somebody else of that name only how it is written tells who is meant.
        let named = self.artists_named(s, &me.title)?;
        let others = named.iter().any(|v| !same_artist(&me, &v.row));
        if one_artist_named(named, &me.title).is_none_or(|v| !same_artist(&me, &v.row)) {
            return Ok(Vec::new());
        }
        let mine = |n: &str| match others {
            true => n.trim() == me.title,
            false => crate::artist_key(n) == key,
        };
        let mut seen = HashSet::new();
        let ids: Vec<Id> = self
            .r()
            .items
            .track_artist_albums(&scope)?
            .into_iter()
            .filter(|(tag, _)| {
                swiftly_naming::split_artist_names(tag)
                    .iter()
                    .any(|n| mine(n))
            })
            .map(|(_, album)| album)
            .filter(|a| seen.insert(*a))
            .collect();
        let mut views = Vec::new();
        for chunk in ids.chunks(200) {
            let q = ItemQuery {
                ids: chunk.to_vec(),
                kinds: vec![ItemKind::Album],
                limit: ItemQuery::MAX_LIMIT,
                ..ItemQuery::default()
            };
            views.extend(self.items_ex(s, q, false)?.items);
        }
        // Their own albums, also those another library files under the same name.
        views.retain(|v| {
            v.row.parent_id != Some(id)
                && v.music
                    .as_ref()
                    .and_then(|m| m.artist.as_ref())
                    .is_none_or(|a| !mine(&a.1))
        });
        views.sort_by(|a, b| {
            b.row
                .year
                .cmp(&a.row.year)
                .then_with(|| a.row.sort_title.cmp(&b.row.sort_title))
        });
        views.truncate(limit);
        Ok(views)
    }

    /// The extras (trailers, featurettes ...) of a movie or series the user may see, trailers
    /// first, then by type and title. `NotFound` when the parent is not visible. An extra
    /// inherits the age rating of its parent.
    pub fn extras(&self, s: &Session, parent: Id) -> Result<Vec<ItemView>> {
        self.visible_row(s, parent)?;
        let q = ItemQuery {
            parent: Some(parent),
            kinds: vec![ItemKind::Extra],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        let mut rows = self.visible_rows(s, q)?;
        rows.sort_by_key(|r| {
            (
                engine_domain::extra_type_of(&r.logical_key),
                r.sort_title.clone(),
            )
        });
        self.enrich(s, rows, false)
    }

    pub fn seasons(&self, s: &Session, series: Id) -> Result<Vec<ItemView>> {
        let rows = self.season_rows(s, series)?;
        self.enrich(s, rows, false)
    }

    fn season_rows(&self, s: &Session, series: Id) -> Result<Vec<ItemRow>> {
        self.visible_row(s, series)?;
        let q = ItemQuery {
            parent: Some(series),
            kinds: vec![ItemKind::Season],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        let mut rows = self.visible_rows(s, q)?;
        rows.sort_by_key(season_no);
        Ok(rows)
    }

    pub fn episodes(&self, s: &Session, series: Id, season: Option<Id>) -> Result<Vec<ItemView>> {
        let rows = self.episode_rows(s, series, season)?;
        self.enrich(s, rows, false)
    }

    /// One page of the episodes of a series, narrowed like Jellyfin's `/Shows/{id}/Episodes`:
    /// season, then the start episode, then the neighbours, then shuffle, then paging. `total`
    /// counts before paging; only the page itself is enriched.
    pub fn episode_page(
        &self,
        s: &Session,
        series: Id,
        q: &EpisodeQuery,
    ) -> Result<Page<ItemView>> {
        let empty = Page {
            items: Vec::new(),
            total: Some(0),
            start: q.start,
        };
        let season = match (q.season, q.season_number) {
            (Some(id), _) => Some(id),
            (None, Some(n)) => {
                match self
                    .season_rows(s, series)?
                    .iter()
                    .find(|r| season_no(r) == n)
                {
                    Some(r) => Some(r.id),
                    None => return Ok(empty),
                }
            }
            (None, None) => None,
        };
        let mut rows = self.episode_rows(s, series, season)?;
        // The id a client kept may be an older one of the same episode; a hidden one is unknown.
        let known = |id: Id| self.visible_row(s, id).map(|r| r.id).ok();
        if let Some(id) = q.start_item {
            match known(id).and_then(|id| rows.iter().position(|r| r.id == id)) {
                Some(at) => drop(rows.drain(..at)),
                None => return Ok(empty),
            }
        }
        if let Some(id) = q.adjacent_to {
            rows = match known(id) {
                Some(id) => neighbours(rows, |r| r.id == id),
                None => return Ok(empty),
            };
        }
        if q.random {
            let list = format!("episodes {series} {season:?}");
            let seed = self.shuffle_seed(s, &list, q.start == 0).to_le_bytes();
            rows.sort_by_cached_key(|r| {
                let mut h = blake3::Hasher::new();
                h.update(&seed);
                h.update(r.id.to_string().as_bytes());
                *h.finalize().as_bytes()
            });
        }
        let total = rows.len() as u64;
        let page = rows
            .into_iter()
            .skip(q.start as usize)
            .take(q.limit.map_or(usize::MAX, |l| l as usize))
            .collect();
        Ok(Page {
            items: self.enrich(s, page, false)?,
            total: Some(total),
            start: q.start,
        })
    }

    fn episode_rows(&self, s: &Session, series: Id, season: Option<Id>) -> Result<Vec<ItemRow>> {
        self.visible_row(s, series)?;
        let episodes_of = |parent: Id, recursive: bool| ItemQuery {
            parent: Some(parent),
            recursive,
            kinds: vec![ItemKind::Episode],
            ..ItemQuery::default()
        };
        let mut rows = match season {
            Some(season) => {
                self.visible_row(s, season)?;
                self.all_visible_rows(s, episodes_of(season, false))?
            }
            None => self.all_visible_rows(s, episodes_of(series, true))?,
        };
        // Specials that air in season N (NFO airs-before/after) are listed in season N, in their
        // slot, as Jellyfin does (`DisplaySpecialsWithinSeasons`, always on here). Season 0 itself
        // keeps every special; a special without airs info stays in season 0 only.
        let mut season_zero = false;
        if let Some(sid) = season {
            let number = self.visible_row(s, sid)?.numbers.and_then(|n| n.season);
            season_zero = number == Some(0);
            if let Some(n) = number.filter(|n| *n > 0) {
                let all = self.all_visible_rows(s, episodes_of(series, true))?;
                rows.extend(all.into_iter().filter(|r| special_airs_in(r) == Some(n)));
            }
        }
        if season_zero {
            // Jellyfin sorts the specials season by name; here by special number.
            rows.sort_by_key(episode_no);
        } else {
            rows.sort_by_key(aired_key);
        }
        Ok(rows)
    }

    /// The episodes of a season in aired order, with the specials that air in it (the Swiftly list
    /// of a season). `None` when `season` is not a season, so the caller lists as usual.
    pub fn season_episodes(&self, s: &Session, season: Id) -> Result<Option<Vec<ItemView>>> {
        // An unknown or hidden id is not a season: the caller's ordinary listing answers it.
        let Ok(row) = self.visible_row(s, season) else {
            return Ok(None);
        };
        match (row.kind, row.parent_id) {
            (ItemKind::Season, Some(series)) => self.episodes(s, series, Some(season)).map(Some),
            _ => Ok(None),
        }
    }

    pub(crate) fn visible_rows(&self, s: &Session, mut q: ItemQuery) -> Result<Vec<ItemRow>> {
        q.user = Some(s.user.id);
        q.visibility = self.sight(s);
        let rows = self.query_rows(q)?.items;
        self.only_visible(s, rows)
    }

    /// `visible_rows` without its cap of one page: reads on until the list ends (a daily show has
    /// more than 1000 episodes).
    pub(crate) fn all_visible_rows(&self, s: &Session, mut q: ItemQuery) -> Result<Vec<ItemRow>> {
        q.start = 0;
        q.limit = q.most();
        q.skip_total = true;
        let most = q.limit;
        let mut out = Vec::new();
        loop {
            let page = self.query_rows_for(s, q.clone())?;
            let n = page.len();
            out.extend(self.only_visible(s, page)?);
            if n < most as usize {
                return Ok(out);
            }
            q.start = q.start.saturating_add(most);
        }
    }

    /// `/UserItems/Resume`: started and not finished, most recently played first.
    pub fn resume(&self, s: &Session, parent: Option<Id>, limit: u32) -> Result<Vec<ItemView>> {
        let q = ItemQuery {
            library: parent.filter(|p| self.r().libraries.get(*p).is_ok()),
            recursive: true,
            kinds: vec![ItemKind::Movie, ItemKind::Episode, ItemKind::Video],
            is_resumable: Some(true),
            sort: vec![(SortField::DatePlayed, SortOrder::Descending)],
            // Read wide, then merge copies: a title in two libraries has the same user data
            // twice, so it would fill two slots of the page.
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        let rows = self.visible_rows(s, q)?;
        let mut rows = self.one_copy_each(rows);
        rows.truncate(limit.clamp(1, ItemQuery::MAX_LIMIT) as usize);
        self.enrich(s, rows, false)
    }

    /// Keeps one copy of every title in `rows` (the same content in two libraries or folders;
    /// user data is keyed by content, so every copy of a title carries the same position and
    /// favourite flag). The copy is chosen deterministically: the library whose kind fits the
    /// item (shows for episodes, movies for movies; a mixed library after that), then the
    /// biggest live file, then the oldest, then the lowest id. The result keeps the order of
    /// `rows`, a title standing where its first copy stood. `rows` must already be limited to
    /// what the user may see, so a copy in a hidden library is never chosen.
    pub(crate) fn one_copy_each(&self, rows: Vec<ItemRow>) -> Vec<ItemRow> {
        let mut first_at: HashMap<String, usize> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            first_at.entry(r.content_key.clone()).or_insert(i);
        }
        let mut lib_kind: HashMap<Id, Option<LibraryKind>> = HashMap::new();
        let mut ranked: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let kind = *lib_kind
                    .entry(r.library_id)
                    .or_insert_with(|| self.r().libraries.get(r.library_id).ok().map(|l| l.kind));
                let fit = match (r.kind, kind) {
                    (ItemKind::Episode | ItemKind::Series, Some(LibraryKind::Shows))
                    | (ItemKind::Movie, Some(LibraryKind::Movies | LibraryKind::Videos)) => 0,
                    (_, Some(LibraryKind::Mixed)) => 1,
                    _ => 2,
                };
                let size = r
                    .files
                    .iter()
                    .filter(|f| f.missing_since.is_none())
                    .map(|f| f.size)
                    .max()
                    .unwrap_or(0);
                (
                    (fit, std::cmp::Reverse(size), r.added_at, r.id.to_string()),
                    i,
                )
            })
            .collect();
        ranked.sort();
        let mut seen = TitleSeen::default();
        let mut kept: Vec<(usize, usize)> = Vec::new();
        for (_, i) in ranked {
            if seen.first(self, &rows[i]) {
                kept.push((first_at[&rows[i].content_key].min(i), i));
            }
        }
        kept.sort();
        let mut rows: Vec<Option<ItemRow>> = rows.into_iter().map(Some).collect();
        kept.into_iter()
            .filter_map(|(_, i)| rows[i].take())
            .collect()
    }

    /// Next up with Jellyfin's defaults: resumable episodes included, no date cutoff.
    pub fn next_up(&self, s: &Session, series: Option<Id>, limit: u32) -> Result<Vec<ItemView>> {
        self.next_up_ex(
            s,
            &NextUpQuery {
                series,
                parent: None,
                limit,
                start: 0,
                enable_resumable: true,
                date_cutoff: None,
                rewatching: false,
            },
        )
    }

    /// `/Shows/NextUp`: per series the episode after the one played last, by the one rule of
    /// `next.rs`. A series nothing was played in does not appear, unless it is the one asked for (`series`): then its first unplayed episode comes,
    /// as in Jellyfin. Newest watch first.
    pub fn next_up_ex(&self, s: &Session, q: &NextUpQuery) -> Result<Vec<ItemView>> {
        let q = NextUpQuery {
            limit: q.limit.clamp(1, 100),
            start: q.start.min(10_000),
            ..q.clone()
        };
        let key = (s.user.id, format!("{q:?}"));
        let now = self.now();
        let changes = self.hub().library_changes();
        if let Some((at, of, v)) = self.next_cache().get(&key)
            && now - at < NEXT_CACHE_MS
            && *of == changes
        {
            return Ok(v.clone());
        }
        let _gate = self.user_gate(s.user.id)?;
        let v = self.next_up_uncached(s, &q)?;
        let mut cache = self.next_cache();
        if cache.len() >= 1000 {
            cache.clear();
        }
        cache.insert(key, (now, changes, v.clone()));
        Ok(v)
    }

    pub(crate) fn next_up_uncached(&self, s: &Session, q: &NextUpQuery) -> Result<Vec<ItemView>> {
        let series_rows = match q.series {
            Some(id) => vec![self.visible_row(s, id)?],
            // A series in two libraries is one series: it gets one NextUp entry.
            None => {
                // Only what this person has begun and not finished can have a next episode: a
                // library of a thousand series is not read episode by episode for it.
                let begun = ItemQuery {
                    library: q.parent.filter(|p| self.r().libraries.get(*p).is_ok()),
                    kinds: vec![ItemKind::Series],
                    recursive: true,
                    is_resumable: Some(true),
                    limit: ItemQuery::MAX_LIMIT,
                    skip_total: true,
                    ..ItemQuery::default()
                };
                let mut rows = self.visible_rows(s, begun.clone())?;
                if q.rewatching {
                    let finished = ItemQuery {
                        is_resumable: None,
                        is_played: Some(true),
                        ..begun
                    };
                    let known: HashSet<Id> = rows.iter().map(|r| r.id).collect();
                    let more = self.visible_rows(s, finished)?;
                    rows.extend(more.into_iter().filter(|r| !known.contains(&r.id)));
                }
                self.one_copy_each(rows)
            }
        };
        // Asked for one series, the answer does not care what somebody took off their start page.
        let dismissed = match q.series {
            Some(_) => HashMap::new(),
            None => self.r().data.dismissed_next(s.user.id)?,
        };
        let mut picks: Vec<(i64, ItemRow)> = Vec::new();
        // What goes on is looked for in all of them at once; the files of the few shown come after that.
        let shows: Vec<Id> = series_rows.iter().map(|r| r.id).collect();
        let walks = self.walks(s, &shows)?;
        for show in &series_rows {
            let Some(walk) = walks.get(&show.id) else {
                continue;
            };
            // Asked for ONE series, Jellyfin always answers (`alwaysEnableFirstEpisode`): a series
            // nothing was played in offers its first unplayed episode, and the date cutoff does not
            // apply. Without a series, such a series does not appear.
            let (when, next) = match walk.last() {
                Some((last, when)) => {
                    if q.series.is_none() && q.date_cutoff.is_some_and(|c| when < c) {
                        continue;
                    }
                    if dismissed
                        .get(&show.content_key)
                        .is_some_and(|at| when <= *at)
                    {
                        continue;
                    }
                    // Somebody watches again: simply the one after it, seen or not.
                    let again = q.rewatching || walk.seen_again(last);
                    (when, walk.after(last, again))
                }
                None if q.series.is_some() => (0, walk.first_open()),
                None => continue,
            };
            let Some(next) = next else {
                continue;
            };
            let in_progress = walk.of(next).is_some_and(|d| d.position_ms > 0);
            if in_progress && !q.enable_resumable {
                continue;
            }
            picks.push((when, next.clone()));
        }
        picks.sort_by_key(|p| std::cmp::Reverse(p.0));
        let mut rows: Vec<ItemRow> = picks
            .into_iter()
            .skip(q.start as usize)
            .take(q.limit.max(1) as usize)
            .map(|(_, r)| r)
            .collect();
        self.r().items.fill_files(&mut rows)?;
        self.enrich(s, rows, false)
    }

    /// `/Shows/Upcoming` (Jellyfin `GetUpcomingEpisodes`): episodes that premiere from yesterday
    /// (UTC) on, soonest first, then by name. Episodes the user has played are left out.
    pub fn upcoming(
        &self,
        s: &Session,
        parent: Option<Id>,
        start: u32,
        limit: u32,
    ) -> Result<Vec<ItemView>> {
        const DAY_MS: i64 = 86_400_000;
        let cutoff = (self.now() / DAY_MS - 1) * DAY_MS;
        let lib = parent.filter(|p| self.r().libraries.get(*p).is_ok());
        let mut q = ItemQuery {
            library: lib,
            kinds: vec![ItemKind::Episode],
            recursive: true,
            hide_missing: true,
            // The newest premieres first: the future ones are in the first page, items without a
            // date sort last.
            sort: vec![(SortField::PremiereDate, SortOrder::Descending)],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        if let Some(p) = parent
            && lib.is_none()
        {
            q.parent = Some(p);
        }
        let mut rows: Vec<ItemRow> = self
            .visible_rows(s, q)?
            .into_iter()
            .filter(|r| r.premiere_at.is_some_and(|p| p >= cutoff))
            .collect();
        let keys: Vec<String> = rows.iter().map(|r| r.content_key.clone()).collect();
        let played: HashSet<String> = self
            .r()
            .data
            .get_many(s.user.id, &keys)?
            .into_iter()
            .filter(|d| d.played)
            .map(|d| d.content_key)
            .collect();
        rows.retain(|r| !played.contains(&r.content_key));
        rows.sort_by(|a, b| {
            a.premiere_at
                .cmp(&b.premiere_at)
                .then_with(|| a.sort_title.cmp(&b.sort_title))
                .then(a.id.cmp(&b.id))
        });
        let page: Vec<ItemRow> = self
            .one_copy_each(rows)
            .into_iter()
            .skip(start as usize)
            .take(limit.clamp(1, 100) as usize)
            .collect();
        self.enrich(s, page, false)
    }

    /// `/Items/Suggestions`: things the user has not finished, a fresh mix per day. `kinds` empty
    /// means movies, series and albums. A pool of the newest titles per kind is shuffled with a
    /// seed of (user, day), so a page does not jump while the user scrolls but changes tomorrow.
    pub fn suggestions(
        &self,
        s: &Session,
        kinds: &[ItemKind],
        start: u32,
        limit: u32,
    ) -> Result<Vec<ItemView>> {
        let kinds: Vec<ItemKind> = if kinds.is_empty() {
            vec![ItemKind::Movie, ItemKind::Series, ItemKind::Album]
        } else {
            kinds.to_vec()
        };
        let mut pool: Vec<ItemRow> = Vec::new();
        for kind in kinds {
            pool.extend(self.visible_rows(
                s,
                ItemQuery {
                    kinds: vec![kind],
                    recursive: true,
                    hide_missing: true,
                    sort: vec![(SortField::DateCreated, SortOrder::Descending)],
                    limit: 300,
                    ..ItemQuery::default()
                },
            )?);
        }
        let pool = self.one_copy_each(pool);
        let keys: Vec<String> = pool
            .iter()
            .filter(|r| !r.kind.played_by_children())
            .map(|r| r.content_key.clone())
            .collect();
        let played: HashSet<String> = self
            .r()
            .data
            .get_many(s.user.id, &keys)?
            .into_iter()
            .filter(|d| d.played)
            .map(|d| d.content_key)
            .collect();
        let day = self.now() / 86_400_000;
        let mut ranked: Vec<([u8; 8], ItemRow)> = pool
            .into_iter()
            .filter(|r| !played.contains(&r.content_key))
            .map(|r| {
                let mut h = blake3::Hasher::new();
                h.update(s.user.id.to_string().as_bytes());
                h.update(&day.to_le_bytes());
                h.update(r.id.to_string().as_bytes());
                let mut k = [0u8; 8];
                k.copy_from_slice(&h.finalize().as_bytes()[..8]);
                (k, r)
            })
            .collect();
        ranked.sort_by_key(|a| a.0);
        let page: Vec<ItemRow> = ranked
            .into_iter()
            .skip(start as usize)
            .take(limit.clamp(1, 100) as usize)
            .map(|(_, r)| r)
            .collect();
        self.enrich(s, page, false)
    }

    pub(crate) fn next_cache(&self) -> std::sync::MutexGuard<'_, crate::NextCache> {
        self.inner
            .next_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Drops the cached NextUp answers of a user and what their lists hold (after a write of theirs).
    pub(crate) fn forget_next_up(&self, user: Id) {
        self.rule_lists().retain(|(u, _), _| *u != user);
        self.next_cache().retain(|(u, _), _| *u != user);
    }

    /// At most one NextUp/Home call per user at a time. A second one (a reload, another tab) waits
    /// its turn for a few seconds instead of failing with 429; only a call stuck behind a very
    /// slow one gets `Busy`.
    pub(crate) fn user_gate(&self, user: Id) -> Result<UserGate<'_>> {
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let taken = !self
                .inner
                .busy_users
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(user);
            if !taken {
                break;
            }
            if std::time::Instant::now() >= give_up {
                return Err(EngineError::Busy {
                    retry_after: std::time::Duration::from_secs(1),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(UserGate { core: self, user })
    }

    /// Runs `f` with all its repository reads in one read transaction (one snapshot).
    pub(crate) fn scoped<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut f = Some(f);
        let mut out = None;
        self.r().items.read_scope(&mut || {
            if let Some(f) = f.take() {
                out = Some(f()?);
            }
            Ok(())
        })?;
        out.ok_or_else(|| EngineError::Db("scoped read did not run".into()))
    }

    /// `/Items/Latest`, new episodes grouped by series.
    pub fn latest(&self, s: &Session, parent: Option<Id>, limit: u32) -> Result<Vec<ItemView>> {
        self.latest_ex(s, parent, limit, true)
    }

    /// `/Items/Latest`: newest additions. With `group`, new episodes collapse into their series
    /// (ordered by the newest episode); without it they come as episodes.
    pub fn latest_ex(
        &self,
        s: &Session,
        parent: Option<Id>,
        limit: u32,
        group: bool,
    ) -> Result<Vec<ItemView>> {
        self.latest_of(
            s,
            &LatestQuery {
                parent,
                limit,
                group,
                ..LatestQuery::default()
            },
        )
    }

    /// [`Core::latest_ex`] with its filters.
    pub fn latest_of(&self, s: &Session, q: &LatestQuery) -> Result<Vec<ItemView>> {
        self.scoped(|| self.latest_impl(s, q, true))
    }

    /// `paged = false` is the original read-everything path, kept so a test can compare the two.
    pub(crate) fn latest_impl(
        &self,
        s: &Session,
        asked: &LatestQuery,
        paged: bool,
    ) -> Result<Vec<ItemView>> {
        let limit = asked.limit.clamp(1, ItemQuery::MAX_LIMIT);
        let want = |k: ItemKind| asked.kinds.is_empty() || asked.kinds.contains(&k);
        // Asked for series alone, the answer is series, grouped or not.
        let group = asked.group || (want(ItemKind::Series) && !want(ItemKind::Episode));
        let lib = asked.parent.and_then(|p| self.r().libraries.get(p).ok());
        if let Some(l) = &lib
            && !s.user.policy.can_see_library(l.id)
        {
            return Ok(Vec::new());
        }
        let (movies, shows) = match lib.as_ref().map(|l| l.kind) {
            Some(LibraryKind::Shows) => (false, true),
            Some(LibraryKind::Movies | LibraryKind::Videos) => (true, false),
            Some(LibraryKind::Mixed) => (true, true),
            Some(_) => (false, false),
            None => (true, true),
        };
        let newest = |kinds: Vec<ItemKind>, n: u32| ItemQuery {
            library: lib.as_ref().map(|l| l.id),
            recursive: true,
            kinds,
            is_played: asked.is_played,
            sort: vec![(SortField::DateCreated, SortOrder::Descending)],
            limit: n,
            skip_total: true,
            ..ItemQuery::default()
        };
        let mut cands: Vec<(i64, ItemRow)> = Vec::new();
        if movies {
            // One query per kind so each walks the (kind, added_at) index and stops at `limit`;
            // merged back into the single order of the old two-kind query.
            let mut rows = Vec::new();
            for kind in [ItemKind::Movie, ItemKind::Video]
                .into_iter()
                .filter(|k| want(*k))
            {
                rows.extend(self.visible_rows(s, newest(vec![kind], limit))?);
            }
            rows.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(a.id.cmp(&b.id)));
            rows.truncate(limit as usize);
            cands.extend(rows.into_iter().map(|r| (r.added_at, r)));
        }
        // Music: Jellyfin groups new tracks into their album (`GroupItems`, default on), so a
        // client's "recently added" shows covers; ungrouped it lists the tracks themselves.
        let music = || match (want(ItemKind::Album), want(ItemKind::Track)) {
            (false, false) => Vec::new(),
            (true, _) if asked.group => vec![ItemKind::Album],
            (true, false) => vec![ItemKind::Album],
            (false, true) if asked.group => vec![ItemKind::Album],
            _ => vec![ItemKind::Track],
        };
        let kinds = match &lib {
            Some(l) if l.kind == LibraryKind::Music => music(),
            Some(l) if !movies && !shows => {
                let mut top = top_level_kinds(l.kind);
                top.retain(|k| want(*k));
                top
            }
            // Over all libraries music shows only when it is asked for.
            None if !asked.kinds.is_empty() => music(),
            _ => Vec::new(),
        };
        if !kinds.is_empty() {
            let rows = self.visible_rows(s, newest(kinds, limit))?;
            cands.extend(rows.into_iter().map(|r| (r.added_at, r)));
        }
        if shows
            && [ItemKind::Series, ItemKind::Season, ItemKind::Episode]
                .map(want)
                .contains(&true)
        {
            // Newest episodes first, read page by page. Stops once `limit` titles survive the
            // duplicate filter below: later episodes can only produce later entries.
            // Starts small (one title usually needs one or two new episodes) and doubles, so a
            // short row does not load hundreds of episodes; the result does not depend on it.
            let mut page = if paged {
                (limit + limit / 2).clamp(24, 800)
            } else {
                ItemQuery::MAX_LIMIT
            };
            let mut seasons: HashMap<Id, Option<Id>> = HashMap::new();
            let mut series_rows: HashMap<Id, ItemRow> = HashMap::new();
            let mut taken: HashSet<Id> = HashSet::new();
            let mut seen = TitleSeen::default();
            let mut survivors = 0usize;
            let mut start = 0u32;
            'pages: loop {
                let mut q = newest(vec![ItemKind::Episode], page);
                q.start = start;
                let raw = self.query_rows_for(s, q)?;
                let fetched = raw.len();
                let raw = self.only_visible(s, raw)?;
                if group {
                    // Seasons and their series of the whole page in two reads.
                    let mut need: Vec<Id> = raw
                        .iter()
                        .filter_map(|e| e.parent_id)
                        .filter(|p| !seasons.contains_key(p))
                        .collect();
                    need.sort();
                    need.dedup();
                    let got = self.r().items.by_ids(&need)?;
                    for id in need {
                        seasons.insert(id, got.get(&id).and_then(|r| r.parent_id));
                    }
                    let mut sids: Vec<Id> = raw
                        .iter()
                        .filter_map(|e| e.parent_id)
                        .filter_map(|p| seasons.get(&p).copied().flatten())
                        .filter(|id| !series_rows.contains_key(id))
                        .collect();
                    sids.sort();
                    sids.dedup();
                    let rows = self.r().items.by_ids(&sids)?.into_values().collect();
                    let rows = self.only_visible(s, rows)?;
                    series_rows.extend(rows.into_iter().map(|r| (r.id, r)));
                }
                for e in raw {
                    if group {
                        let Some(season) = e.parent_id else { continue };
                        let series = match seasons.get(&season) {
                            Some(x) => *x,
                            None => {
                                let x = self.r().items.by_id(season)?.and_then(|r| r.parent_id);
                                seasons.insert(season, x);
                                x
                            }
                        };
                        let Some(series) = series else { continue };
                        if !taken.insert(series) {
                            continue;
                        }
                        if let Some(row) = series_rows.get(&series).cloned() {
                            if seen.first(self, &row) {
                                survivors += 1;
                            }
                            cands.push((e.added_at, row));
                        }
                    } else {
                        let at = e.added_at;
                        if seen.first(self, &e) {
                            survivors += 1;
                        }
                        cands.push((at, e));
                    }
                    if paged && survivors >= limit as usize {
                        break 'pages;
                    }
                }
                if !paged || fetched < page as usize || start + page > MAX_EPISODE_SCAN {
                    break;
                }
                start += page;
                page = (page * 2).min(800);
            }
        }
        cands.sort_by_key(|c| std::cmp::Reverse(c.0));
        // One title can live in two folders or libraries (a series in "TV" and in "Test");
        // the row shows it once, with the newest additions first.
        let mut seen = TitleSeen::default();
        seen.note(self, cands.iter().map(|(_, r)| r))?;
        cands.retain(|(_, r)| seen.first(self, r));
        let mut rows: Vec<ItemRow> = cands
            .into_iter()
            .take(limit as usize)
            .map(|(_, r)| r)
            .collect();
        self.add_versions(s, &mut rows, Some(&seen.versions))?;
        self.enrich_whole(s, rows, false, Shown::of(&ItemQuery::default()))
    }

    /// The stored image of an item (anonymous in Jellyfin; ids are not guessable).
    /// The source files and widths the image warm-up renders: every first picture of an item
    /// (widths by kind) and of a person (cast sizes), newest first, one entry per file. Pictures
    /// of a file that is gone are not listed.
    pub fn image_warm_targets(&self) -> Result<Vec<engine_images::WarmTarget>> {
        let items = self.r().images.list_warmable(ImageOwner::Item)?;
        let people = self.r().images.list_warmable(ImageOwner::Person)?;
        let mut out = warm_targets(&items, &people);
        let made = |t: &engine_images::WarmTarget| {
            let svc = self.image_service();
            svc.is_some_and(|s| s.knows(&t.path, &t.tag))
        };
        out.retain(|t| made(t) || t.path.is_file());
        Ok(out)
    }

    pub fn image(&self, item: Id, kinds: &[&str], index: u32) -> Result<ImageRow> {
        // An item, or else a person (cast portraits use the person's id).
        let (owner, owner_id) = match self.row_or_film(item)? {
            Some(row) => (ImageOwner::Item, row.id),
            None => (ImageOwner::Person, item),
        };
        let own = self
            .r()
            .images
            .list(owner, owner_id)?
            .into_iter()
            .find(|i| kinds.iter().any(|k| i.kind.eq_ignore_ascii_case(k)) && i.idx == index);
        if let Some(i) = own {
            return Ok(i);
        }
        if owner == ImageOwner::Item
            && index == 0
            && kinds
                .iter()
                .any(|k| k.eq_ignore_ascii_case("primary") || k.eq_ignore_ascii_case("poster"))
            && let Some(row) = self.r().items.by_id(owner_id)?
            && let Some(i) = self.borrowed_primary(&row)?
        {
            return Ok(i);
        }
        Err(EngineError::NotFound)
    }

    /// A series or season without a cover of its own (nothing matched at the provider, no
    /// folder.jpg) borrows the still of its first episode that has one, so the list never shows an
    /// empty placeholder.
    pub(crate) fn borrowed_primary(&self, row: &ItemRow) -> Result<Option<ImageRow>> {
        if row.kind == ItemKind::Album {
            // An album without folder art shows the cover embedded in its first track that has one.
            let mut tracks = self.r().items.query(&ItemQuery {
                parent: Some(row.id),
                kinds: vec![ItemKind::Track],
                hide_missing: true,
                limit: 300,
                ..ItemQuery::default()
            })?;
            tracks.items.sort_by_key(|r| {
                let n = r.numbers.unwrap_or_default();
                (n.season.unwrap_or(0), n.episode.unwrap_or(0))
            });
            let ids: Vec<Id> = tracks.items.iter().map(|e| e.id).collect();
            return self.first_present_primary(&ids);
        }
        if !matches!(row.kind, ItemKind::Series | ItemKind::Season) {
            return Ok(None);
        }
        let mut eps = self.r().items.query(&ItemQuery {
            parent: Some(row.id),
            recursive: true,
            kinds: vec![ItemKind::Episode],
            hide_missing: true,
            limit: 200,
            ..ItemQuery::default()
        })?;
        eps.items.sort_by_key(|r| (season_no(r), episode_no(r)));
        let ids: Vec<Id> = eps.items.iter().map(|e| e.id).collect();
        self.first_present_primary(&ids)
    }

    /// The first cover among `ids` whose file is still there (a lost file is skipped, so the tag
    /// never answers 404). The covers of all ids are read in one batch; files are looked at only
    /// until the first one is there.
    fn first_present_primary(&self, ids: &[Id]) -> Result<Option<ImageRow>> {
        Ok(self
            .r()
            .images
            .primaries(ImageOwner::Item, ids)?
            .into_iter()
            .find(|i| self.picture_there(i)))
    }

    /// The artist tag of a track's file when it differs from the album artist.
    pub(crate) fn track_artist_of(
        &self,
        row: &ItemRow,
        album_artist: Option<&(Id, String)>,
    ) -> Option<String> {
        // An administrator's choice wins over the file's tag (`track_artist` is a locked field).
        if row.locked_fields.iter().any(|f| f == "track_artist")
            && let Some(a) = self
                .inner
                .meta
                .as_ref()
                .and_then(|m| m.track_artist_override(row.id).ok().flatten())
        {
            let same = album_artist.is_some_and(|(_, n)| n.trim().eq_ignore_ascii_case(a.trim()));
            return (!same).then_some(a);
        }
        let f = row.files.iter().find(|f| {
            f.kind == FileKind::Audio && f.missing_since.is_none() && f.unreadable_since.is_none()
        })?;
        let tags = self.r().files.media_info(f.id).ok()??.tags?;
        let a = tags.artist?.trim().to_owned();
        let same = album_artist.is_some_and(|(_, n)| n.trim().eq_ignore_ascii_case(&a));
        (!a.is_empty() && !same).then_some(a)
    }

    /// [`Self::borrowed_primary`] remembered per container for the length of one list answer.
    fn borrowed_memo(
        &self,
        row: &ItemRow,
        memo: &mut HashMap<Id, Option<ImageRow>>,
    ) -> Result<Option<ImageRow>> {
        if let Some(v) = memo.get(&row.id) {
            return Ok(v.clone());
        }
        let v = self.borrowed_primary(row)?;
        memo.insert(row.id, v.clone());
        Ok(v)
    }

    /// Loads the media sources of the playable items in `views` (lists that were built without
    /// them, when the client asked for `Fields=Path`).
    pub fn load_sources<'a>(
        &self,
        s: &Session,
        views: impl IntoIterator<Item = &'a mut ItemView>,
    ) -> Result<()> {
        let mut views: Vec<&mut ItemView> = (views.into_iter())
            .filter(|v| {
                v.sources.is_empty()
                    && matches!(
                        v.row.kind,
                        ItemKind::Movie
                            | ItemKind::Episode
                            | ItemKind::Video
                            | ItemKind::Track
                            | ItemKind::Extra
                            | ItemKind::Book
                            | ItemKind::AudioBook
                    )
            })
            .collect();
        let mut titles = HashMap::new();
        for part in views.chunks_mut(ItemQuery::MAX_LIMIT as usize) {
            let facts = self.source_facts(part.iter().map(|v| &v.row))?;
            for v in part {
                v.sources = self.sources_from(&v.row, &facts);
                self.add_wish_in(s, &v.row, &mut v.sources, &mut titles)?;
            }
        }
        Ok(())
    }

    /// Fills the net trailers of the films and series in `views` (lists asked for with
    /// `Fields=RemoteTrailers`), in one read.
    pub fn load_trailers(&self, views: &mut [ItemView]) -> Result<()> {
        let Some(m) = &self.inner.meta else {
            return Ok(());
        };
        let ids: Vec<Id> = views
            .iter()
            .filter(|v| matches!(v.row.kind, ItemKind::Movie | ItemKind::Series))
            .map(|v| v.row.id)
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let found = m.values_many(&ids, NetTrailer::VALUE_KIND)?;
        for v in views {
            if let Some(t) = found.get(&v.row.id) {
                v.trailers = trailers_from(t);
            }
        }
        Ok(())
    }

    /// The book fields of an item; with `detail` also the parts and chapters of an audiobook.
    pub(crate) fn book_view(&self, row: &ItemRow, detail: bool) -> Result<BookView> {
        let meta = self.r().items.book_meta(row.id)?.unwrap_or_default();
        let mut v = BookView {
            meta,
            ..BookView::default()
        };
        if !detail || row.kind != ItemKind::AudioBook {
            return Ok(v);
        }
        let mut offset = 0i64;
        for (n, src) in self.sources_of(row)?.iter().enumerate() {
            let part_no = u32::try_from(n + 1).unwrap_or(u32::MAX);
            let duration_ms = src
                .info
                .as_ref()
                .and_then(|i| i.duration_ms)
                .unwrap_or(0)
                .max(0);
            v.parts.push(BookPart {
                file_id: src.file.id,
                name: src.file.name.clone(),
                part_no,
                size: src.file.size,
                duration_ms,
                offset_ms: offset,
            });
            for (i, (start, name)) in self
                .r()
                .files
                .chapters(src.file.id)?
                .into_iter()
                .enumerate()
            {
                let title = name
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| format!("{}", v.chapters.len() + i + 1));
                v.chapters.push(BookChapter {
                    start_ms: offset + start.max(0),
                    title,
                    part_no,
                });
            }
            offset += duration_ms;
        }
        Ok(v)
    }

    /// The parts of a film that is split in files, in play order; empty for every other item.
    /// A part whose length is not probed yet counts 0 ms.
    pub fn parts_of(&self, row: &ItemRow) -> Result<Vec<PartView>> {
        if !is_multipart(row) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut offset = 0i64;
        for src in self.sources_of(row)? {
            let Some(part_no) = src.file.part_no else {
                continue;
            };
            let duration_ms = src
                .info
                .as_ref()
                .and_then(|i| i.duration_ms)
                .unwrap_or(0)
                .max(0);
            out.push(PartView {
                file_id: src.file.id,
                part_no,
                duration_ms,
                offset_ms: offset,
            });
            offset += duration_ms;
        }
        Ok(out)
    }

    pub(crate) fn sources_of(&self, row: &ItemRow) -> Result<Vec<SourceView>> {
        Ok(self.sources_from(row, &self.source_facts([row])?))
    }

    /// Reads for all of `rows` at once what [`Core::sources_from`] needs.
    pub(crate) fn source_facts<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a ItemRow>,
    ) -> Result<SourceFacts> {
        let (mut files, mut tracks) = (Vec::new(), Vec::new());
        let mut dirs = HashSet::new();
        for row in rows {
            if row.kind == ItemKind::Track {
                tracks.push(row.id);
            }
            for f in row.files.iter().filter(|f| is_source(row.kind, f)) {
                files.push(f.id);
                dirs.insert(f.dir_id);
            }
        }
        let dirs: Vec<Id> = dirs.into_iter().collect();
        Ok(SourceFacts {
            infos: self.r().files.media_infos(&files)?,
            cues: if tracks.is_empty() {
                HashMap::new()
            } else {
                self.r().items.cue_tracks(&tracks)?
            },
            dirs: self.r().dirs.get_many(&dirs)?,
        })
    }

    pub(crate) fn sources_from(&self, row: &ItemRow, facts: &SourceFacts) -> Vec<SourceView> {
        let mut out = Vec::new();
        for f in row.files.iter().filter(|f| is_source(row.kind, f)) {
            let mut info = facts.infos.get(&f.id).cloned();
            let cue = facts.cues.get(&row.id).copied();
            let cue = cue.filter(|c| c.file_id == f.id);
            if let (Some(c), Some(i)) = (&cue, info.as_mut()) {
                i.duration_ms = cue_length(c, i.duration_ms);
            }
            let dir = facts.dirs.get(&f.dir_id);
            let external = match dir {
                Some(d) if f.kind == FileKind::Video => self.sidecars_in(d, row.library_id, f),
                _ => Vec::new(),
            };
            let path = dir.map(|d| engine_domain::roots::file_path(&d.path, &f.name));
            out.push(SourceView {
                file: f.clone(),
                info,
                external,
                path,
                disc_parts: Vec::new(),
                cue,
                wish: None,
            });
        }
        // Two versions may have the same name in their folders: the id keeps their order.
        out.sort_by_key(|v| (v.file.part_no.unwrap_or(0), v.file.name.clone(), v.file.id));
        Self::collapse_disc(out)
    }

    /// The VOBs of a DVD folder become ONE source (the first VOB stands for all): summed size
    /// and duration, the paths in play order. Without every path the VOBs stay single files.
    fn collapse_disc(sources: Vec<SourceView>) -> Vec<SourceView> {
        let (disc, mut rest): (Vec<_>, Vec<_>) =
            sources.into_iter().partition(|v| is_disc_part(&v.file));
        if disc.is_empty() {
            return rest;
        }
        let paths: Option<Vec<std::path::PathBuf>> = disc.iter().map(|v| v.path.clone()).collect();
        let Some(paths) = paths else {
            rest.extend(disc);
            return rest;
        };
        let ms: i64 = disc
            .iter()
            .filter_map(|v| v.info.as_ref().and_then(|i| i.duration_ms))
            .map(|d| d.max(0))
            .sum();
        let size: u64 = disc.iter().map(|v| v.file.size).sum();
        let Some(mut one) = disc.into_iter().next() else {
            return rest;
        };
        one.file.size = size;
        if let Some(i) = one.info.as_mut() {
            i.duration_ms = Some(ms);
        }
        one.disc_parts = paths;
        let mut out = vec![one];
        out.extend(rest);
        out
    }

    /// Duration of the first readable file of `row` from its probe, if any.
    /// The live media files of a row that can carry a duration, in play order.
    pub(crate) fn probe_candidates(row: &ItemRow) -> Vec<Id> {
        let mut files: Vec<&engine_domain::FileRow> = row
            .files
            .iter()
            .filter(|f| {
                f.missing_since.is_none()
                    && f.unreadable_since.is_none()
                    && (matches!(f.kind, FileKind::Video | FileKind::Audio)
                        || (row.kind == ItemKind::Photo && f.kind == FileKind::Image))
            })
            .collect();
        files.sort_by_key(|f| (f.part_no.unwrap_or(0), f.name.clone(), f.id));
        files.into_iter().map(|f| f.id).collect()
    }

    /// The probed duration of a row's first file that has one.
    pub(crate) fn probed_runtime_ms(&self, row: &ItemRow) -> Result<Option<i64>> {
        if row.kind == ItemKind::Track
            && let Some(c) = self.r().items.cue_track(row.id)?
        {
            let file = self
                .r()
                .files
                .durations(&[c.file_id])?
                .get(&c.file_id)
                .copied();
            return Ok(cue_length(&c, file));
        }
        let files = Self::probe_candidates(row);
        if files.is_empty() {
            return Ok(None);
        }
        let durations = self.r().files.durations(&files)?;
        Ok(Self::probed_from(row, &durations))
    }

    /// The first stored duration among the row's files, read from `durations` (one batched read
    /// for a whole page, see `enrich`).
    pub(crate) fn probed_from(row: &ItemRow, durations: &HashMap<Id, i64>) -> Option<i64> {
        let mut files = Self::probe_candidates(row).into_iter();
        let disc = row
            .files
            .iter()
            .any(|f| f.missing_since.is_none() && is_disc_part(f));
        if row.kind == ItemKind::AudioBook || disc || is_multipart(row) {
            // A multi-part audiobook, a DVD folder or a film in parts (cd1, cd2) is as long as
            // all its parts together.
            let sum: i64 = files.filter_map(|f| durations.get(&f).copied()).sum();
            return (sum > 0).then_some(sum);
        }
        files.find_map(|f| durations.get(&f).copied())
    }

    pub(crate) fn enrich(
        &self,
        s: &Session,
        rows: Vec<ItemRow>,
        with_sources: bool,
    ) -> Result<Vec<ItemView>> {
        self.enrich_for(s, rows, with_sources, Shown::of(&ItemQuery::default()))
    }

    /// [`Core::enrich`] without what is not `shown`.
    pub(crate) fn enrich_for(
        &self,
        s: &Session,
        mut rows: Vec<ItemRow>,
        with_sources: bool,
        shown: Shown,
    ) -> Result<Vec<ItemView>> {
        self.add_versions(s, &mut rows, None)?;
        self.enrich_whole(s, rows, with_sources, shown)
    }

    /// [`Core::enrich_for`] for rows that have the files of their versions already.
    fn enrich_whole(
        &self,
        s: &Session,
        rows: Vec<ItemRow>,
        with_sources: bool,
        shown: Shown,
    ) -> Result<Vec<ItemView>> {
        let Shown { pictures, state } = shown;
        let lang = self.genre_language();
        let again = self.now() - WATCHED_AGAIN_MS;
        let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
        let keys: Vec<String> = rows.iter().map(|r| r.content_key.clone()).collect();
        let data = if state {
            self.r().data.get_many(s.user.id, &keys)?
        } else {
            Vec::new()
        };
        let data: HashMap<String, UserItemData> = data
            .into_iter()
            .map(|d| (d.content_key.clone(), d))
            .collect();
        let counts = self.r().items.children_counts(&ids)?;
        // An album's runtime is the sum of its tracks' (Jellyfin: Folder refresh), one query.
        let album_ids: Vec<Id> = rows
            .iter()
            .filter(|r| r.kind == ItemKind::Album)
            .map(|r| r.id)
            .collect();
        let album_runtimes = if album_ids.is_empty() {
            HashMap::new()
        } else {
            self.r().items.album_runtimes(&album_ids)?
        };
        // One batched read per kind of data for the whole page (the loop below only looks up).
        let mut parents: HashMap<Id, Option<ItemRow>> = HashMap::new();
        {
            let has_parent = |r: &&ItemRow| {
                matches!(
                    r.kind,
                    ItemKind::Track | ItemKind::Album | ItemKind::Episode | ItemKind::Season
                )
            };
            let mut want: Vec<Id> = rows
                .iter()
                .filter(has_parent)
                .filter_map(|r| r.parent_id)
                .collect();
            want.sort();
            want.dedup();
            let first = self.r().items.by_ids(&want)?;
            let mut up: Vec<Id> = rows
                .iter()
                .filter(|r| matches!(r.kind, ItemKind::Track | ItemKind::Episode))
                .filter_map(|r| r.parent_id)
                .filter_map(|p| first.get(&p).and_then(|p| p.parent_id))
                .collect();
            up.sort();
            up.dedup();
            let second = self.r().items.by_ids(&up)?;
            for id in want {
                parents.insert(id, first.get(&id).cloned());
            }
            for id in up {
                parents
                    .entry(id)
                    .or_insert_with(|| second.get(&id).cloned());
            }
        }
        let mut pic_ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
        pic_ids.extend(parents.values().flatten().map(|p| p.id));
        pic_ids.extend(parents.keys().copied());
        pic_ids.sort();
        pic_ids.dedup();
        // Every picture is looked for on the disk: not for a list that shows none.
        let mut pics: HashMap<Id, Vec<ImageRow>> = if pictures {
            self.r()
                .images
                .list_many(ImageOwner::Item, &pic_ids)?
                .into_iter()
                .map(|(k, v)| (k, self.only_present(v)))
                .collect()
        } else {
            HashMap::new()
        };
        if pictures && let Some(w) = &self.inner.poster_wishes {
            let series = parents.values().flatten();
            let bare: Vec<Id> = rows
                .iter()
                .chain(series)
                .filter(|r| {
                    r.metadata_at.is_none()
                        && matches!(r.kind, ItemKind::Movie | ItemKind::Series)
                        && !pics.get(&r.id).is_some_and(|p| {
                            p.iter().any(|i| {
                                matches!(i.kind.as_str(), "primary" | "poster")
                                    && i.source != "generated"
                            })
                        })
                })
                .map(|r| r.id)
                .collect();
            w.add(&bare);
        }
        for id in &pic_ids {
            pics.entry(*id).or_default();
        }
        let (genre_map, studio_map) = match &self.inner.meta {
            Some(m) => {
                let own: Vec<Id> = rows.iter().map(|r| r.id).collect();
                // A track without genres of its own reads its album's and artist's.
                let genre_ids = if rows.iter().any(|r| r.kind == ItemKind::Track) {
                    &pic_ids
                } else {
                    &own
                };
                (
                    m.values_many(genre_ids, "genre")?,
                    m.values_many(&own, "studio")?,
                )
            }
            None => (HashMap::new(), HashMap::new()),
        };
        // An album without genres of its own has its tracks' (it is found by those, too).
        let album_genres = match &self.inner.meta {
            Some(m) => {
                let bare: Vec<Id> = rows
                    .iter()
                    .filter(|r| r.kind == ItemKind::Album && !genre_map.contains_key(&r.id))
                    .map(|r| r.id)
                    .collect();
                if bare.is_empty() {
                    HashMap::new()
                } else {
                    m.album_track_genres(&bare)?
                }
            }
            None => HashMap::new(),
        };
        let series_ids: Vec<Id> = rows
            .iter()
            .filter(|r| r.kind == ItemKind::Series)
            .map(|r| r.id)
            .collect();
        let status_map = match &self.inner.meta {
            Some(m) if !series_ids.is_empty() => {
                m.values_many(&series_ids, SeriesStatus::VALUE_KIND)?
            }
            _ => HashMap::new(),
        };
        let durations = {
            let mut files: Vec<Id> = rows
                .iter()
                .filter(|r| {
                    matches!(
                        r.kind,
                        ItemKind::Movie
                            | ItemKind::Episode
                            | ItemKind::Video
                            | ItemKind::Track
                            | ItemKind::Extra
                            | ItemKind::AudioBook
                    )
                })
                .flat_map(Self::probe_candidates)
                .collect();
            files.sort();
            files.dedup();
            if files.is_empty() {
                HashMap::new()
            } else {
                self.r().files.durations(&files)?
            }
        };
        // Cue sheet tracks are slices of an album file: their runtime is the slice.
        let cue_of = {
            let tracks: Vec<Id> = rows
                .iter()
                .filter(|r| r.kind == ItemKind::Track)
                .map(|r| r.id)
                .collect();
            if tracks.is_empty() {
                HashMap::new()
            } else {
                self.r().items.cue_tracks(&tracks)?
            }
        };
        // Of every series, season, album and artist of the page, in one read: it decides whether they are played.
        // 1000 series with 100 episodes each: about 32 ms for a page of 100, 0.3 s for all 1000 (SQLite on a Mac).
        let unplayed_of = {
            let roots: Vec<(Id, ItemKind)> = rows
                .iter()
                .filter(|_| state)
                .filter_map(|r| match r.kind {
                    ItemKind::Series | ItemKind::Season => Some((r.id, ItemKind::Episode)),
                    ItemKind::Album | ItemKind::Artist => Some((r.id, ItemKind::Track)),
                    _ => None,
                })
                .collect();
            if roots.is_empty() {
                HashMap::new()
            } else {
                self.r()
                    .items
                    .unplayed_counts(s.user.id, &self.sight(s), &roots)?
            }
        };
        let mut borrowed: HashMap<Id, Option<ImageRow>> = HashMap::new();
        if pictures {
            // Containers without a cover of their own borrow one from their children: asked for
            // all of them in one read.
            let has_cover = |id: &Id| {
                pics.get(id).is_some_and(|v| {
                    v.iter()
                        .any(|i| matches!(i.kind.as_str(), "primary" | "poster"))
                })
            };
            let mut roots: Vec<(Id, ItemKind)> = Vec::new();
            let mut add = |r: &ItemRow| {
                let kind = match r.kind {
                    ItemKind::Series | ItemKind::Season => ItemKind::Episode,
                    ItemKind::Album => ItemKind::Track,
                    _ => return,
                };
                if !has_cover(&r.id) && !roots.iter().any(|(i, _)| *i == r.id) {
                    roots.push((r.id, kind));
                }
            };
            for r in &rows {
                add(r);
                if r.kind == ItemKind::Track
                    && let Some(Some(al)) = r.parent_id.map(|p| parents.get(&p))
                    && let Some(al) = al
                {
                    add(al);
                }
            }
            if !roots.is_empty()
                && let Some(found) = self.r().images.borrowed_covers(&roots)?
            {
                for (id, _) in roots {
                    let cover = found
                        .get(&id)
                        .and_then(|v| v.iter().find(|i| self.picture_there(i)))
                        .cloned();
                    borrowed.insert(id, cover);
                }
            }
        }
        let mut parent_of = |id: Option<Id>| -> Result<Option<ItemRow>> {
            let Some(id) = id else { return Ok(None) };
            if let Some(p) = parents.get(&id) {
                return Ok(p.clone());
            }
            let p = self.r().items.by_id(id)?;
            parents.insert(id, p.clone());
            Ok(p)
        };
        // The pictures of one series, read once however many of its episodes are in the page.
        let mut series_pics: HashMap<Id, Vec<ImageRow>> = HashMap::new();
        let mut album_tags: HashMap<Id, Option<String>> = HashMap::new();
        let mut inherited_genres: HashMap<Id, Vec<String>> = HashMap::new();
        let track_ids: Vec<Id> = rows
            .iter()
            .filter(|r| r.kind == ItemKind::Track)
            .map(|r| r.id)
            .collect();
        let with_lyrics = if track_ids.is_empty() {
            HashSet::new()
        } else {
            self.r().items.tracks_with_lyrics(&track_ids)?
        };
        let gain_ids: Vec<Id> = rows
            .iter()
            .filter(|r| matches!(r.kind, ItemKind::Track | ItemKind::Album))
            .map(|r| r.id)
            .collect();
        let mut gains = if gain_ids.is_empty() {
            HashMap::new()
        } else {
            self.r().items.gains_of(&gain_ids)?
        };
        let mut out = Vec::with_capacity(rows.len());
        let facts = if with_sources {
            self.source_facts(&rows)?
        } else {
            SourceFacts::default()
        };
        let mut wish_titles = HashMap::new();
        for mut row in rows {
            // The probed duration of the file is the runtime, as in Jellyfin (the probe runs after
            // the metadata providers and wins). A metadata runtime (TMDB's series-wide episode
            // length, an NFO guess) is only the fallback for files that were not probed. A wrong
            // runtime made the player's remaining time and "next episode" timing disagree with the
            // real file, and the resume percentage wrong.
            if matches!(
                row.kind,
                ItemKind::Movie
                    | ItemKind::Episode
                    | ItemKind::Video
                    | ItemKind::Track
                    | ItemKind::Extra
                    | ItemKind::AudioBook
            ) {
                let probed = match cue_of.get(&row.id) {
                    Some(c) => cue_length(c, durations.get(&c.file_id).copied()),
                    None => Self::probed_from(&row, &durations),
                };
                row.runtime_ms = effective_runtime_ms(probed, row.runtime_ms);
            }
            if row.kind == ItemKind::Album {
                row.runtime_ms = album_runtimes.get(&row.id).copied().or(row.runtime_ms);
            }
            let (mut series, mut season) = (None, None);
            let mut music = None;
            match row.kind {
                ItemKind::Track => {
                    let mut m = MusicRefs::default();
                    if let Some(al) = parent_of(row.parent_id)? {
                        m.album_image_tag = match album_tags.get(&al.id) {
                            Some(t) => t.clone(),
                            None => {
                                let own = pics.get(&al.id).and_then(|p| {
                                    p.iter()
                                        .find(|i| matches!(i.kind.as_str(), "primary" | "poster"))
                                });
                                let t = match own {
                                    Some(i) => Some(i.tag.clone()),
                                    None if pictures => {
                                        self.borrowed_memo(&al, &mut borrowed)?.map(|i| i.tag)
                                    }
                                    None => None,
                                };
                                album_tags.insert(al.id, t.clone());
                                t
                            }
                        };
                        if let Some(ar) = parent_of(al.parent_id)? {
                            m.artist = Some((ar.id, ar.title));
                        }
                        // Files name the year of the album; a song shows it as its own.
                        row.year = row.year.or(al.year);
                        m.album = Some((al.id, al.title));
                    }
                    m.track_artist = self.track_artist_of(&row, m.artist.as_ref());
                    m.has_lyrics = with_lyrics.contains(&row.id);
                    m.gain = gains.remove(&row.id);
                    music = Some(m);
                }
                ItemKind::Album => {
                    let mut m = MusicRefs::default();
                    if let Some(ar) = parent_of(row.parent_id)? {
                        m.artist = Some((ar.id, ar.title));
                    }
                    m.gain = gains.remove(&row.id);
                    music = Some(m);
                }
                _ => {}
            }
            match row.kind {
                ItemKind::Episode => {
                    if let Some(se) = parent_of(row.parent_id)? {
                        season = Some((se.id, se.title.clone(), se.numbers.and_then(|n| n.season)));
                        if let Some(sr) = parent_of(se.parent_id)? {
                            series = Some((sr.id, sr.title));
                        }
                    }
                }
                ItemKind::Season => {
                    if let Some(sr) = parent_of(row.parent_id)? {
                        series = Some((sr.id, sr.title));
                    }
                }
                _ => {}
            }
            let mut images = pics.get(&row.id).cloned().unwrap_or_default();
            if pictures
                && !images
                    .iter()
                    .any(|i| matches!(i.kind.as_str(), "primary" | "poster"))
                && let Some(b) = self.borrowed_memo(&row, &mut borrowed)?
            {
                images.push(b);
            }
            let series_images = match &series {
                Some((sid, _)) => match series_pics.get(sid) {
                    Some(v) => v.clone(),
                    None => {
                        let v = pics.get(sid).cloned().unwrap_or_default();
                        series_pics.insert(*sid, v.clone());
                        v
                    }
                },
                None => Vec::new(),
            };
            let (mut genres, mut studios, mut people) = (Vec::new(), Vec::new(), Vec::new());
            let mut trailers = Vec::new();
            let mut person_tags = HashMap::new();
            if let Some(m) = &self.inner.meta {
                genres = engine_domain::canonical_genres(
                    genre_map
                        .get(&row.id)
                        .or_else(|| album_genres.get(&row.id))
                        .map_or(&[][..], Vec::as_slice),
                    &lang,
                );
                if row.kind == ItemKind::Track {
                    let owners: Vec<Id> = music
                        .iter()
                        .flat_map(|mr: &MusicRefs| mr.album.iter().chain(mr.artist.iter()))
                        .map(|(id, _)| *id)
                        .collect();
                    genres = effective_genres(std::mem::take(&mut genres), &owners, |owner| {
                        if let Some(g) = inherited_genres.get(&owner) {
                            return Ok(g.clone());
                        }
                        let g = engine_domain::canonical_genres(
                            genre_map.get(&owner).map_or(&[][..], Vec::as_slice),
                            &lang,
                        );
                        inherited_genres.insert(owner, g.clone());
                        Ok(g)
                    })?;
                }
                studios = studio_map.get(&row.id).cloned().unwrap_or_default();
                if with_sources {
                    trailers = trailers_from(&m.values(row.id, NetTrailer::VALUE_KIND)?);
                    people = m.people(row.id)?;
                    for p in people.iter().filter(|_| pictures) {
                        if let Some(i) = self
                            .only_present(self.r().images.list(ImageOwner::Person, p.person_id)?)
                            .into_iter()
                            .find(|i| i.kind == "primary")
                        {
                            person_tags.insert(p.person_id, i.tag);
                        }
                    }
                }
            }
            let sources = if with_sources {
                let mut sources = self.sources_from(&row, &facts);
                self.add_wish_in(s, &row, &mut sources, &mut wish_titles)?;
                sources
            } else {
                Vec::new()
            };
            let unplayed = unplayed_of.get(&row.id).copied();
            let photo = (row.kind == ItemKind::Photo).then(|| {
                row.files
                    .iter()
                    .find(|f| f.missing_since.is_none())
                    .and_then(|f| self.r().files.media_info(f.id).ok().flatten())
                    .and_then(|i| i.tags)
                    .and_then(|t| t.exif)
                    .unwrap_or_default()
            });
            let book = match row.kind {
                ItemKind::Book | ItemKind::AudioBook => Some(self.book_view(&row, with_sources)?),
                _ => None,
            };
            let parts = self.parts_of(&row)?;
            let mut view = ItemView {
                book,
                parts,
                photo,
                unplayed,
                data: data
                    .get(&row.content_key)
                    .cloned()
                    .map(|d| d.for_kind(row.kind).one_state(row.kind, again)),
                counts: counts.get(&row.id).copied(),
                images,
                genres,
                studios,
                people,
                person_tags,
                trailers,
                series_status: status_map
                    .get(&row.id)
                    .and_then(|v| SeriesStatus::parse(v.first()?)),
                series,
                series_images,
                season,
                sources,
                music,
                row,
            };
            if view.all_played()
                && let Some(d) = view.data.as_mut()
            {
                d.played = true;
            }
            out.push(view);
        }
        Ok(out)
    }
}

fn trailers_from(values: &[String]) -> Vec<NetTrailer> {
    values
        .iter()
        .filter_map(|v| NetTrailer::from_value(v))
        .collect()
}

/// A track's own genres, else those of the first owner (album, then artist) that has any: it shows and is found by those (Jellyfin keeps genres per item only; this is our fallback).
fn effective_genres(
    own: Vec<String>,
    owners: &[Id],
    mut read: impl FnMut(Id) -> Result<Vec<String>>,
) -> Result<Vec<String>> {
    if !own.is_empty() {
        return Ok(own);
    }
    for owner in owners {
        let g = read(*owner)?;
        if !g.is_empty() {
            return Ok(g);
        }
    }
    Ok(Vec::new())
}

/// The runtime an item shows: the probed duration of its file when there is one, else the
/// metadata runtime (Jellyfin: the probe runs last and wins).
/// Length of a cue slice: its own, else what is left of the file after its start.
pub fn cue_length(c: &engine_domain::CueTrack, file_ms: Option<i64>) -> Option<i64> {
    c.duration_ms
        .or_else(|| file_ms.map(|f| f - c.offset_ms))
        .filter(|d| *d > 0)
}

pub(crate) fn effective_runtime_ms(probed: Option<i64>, metadata: Option<i64>) -> Option<i64> {
    probed.filter(|p| *p > 0).or(metadata)
}

#[cfg(test)]
mod runtime_tests {
    use super::effective_runtime_ms as eff;

    #[test]
    fn probe_wins_over_metadata() {
        assert_eq!(eff(Some(2_000_000), Some(3_600_000)), Some(2_000_000));
        assert_eq!(eff(None, Some(3_600_000)), Some(3_600_000));
        assert_eq!(eff(Some(0), Some(3_600_000)), Some(3_600_000));
        assert_eq!(eff(Some(2_000_000), None), Some(2_000_000));
        assert_eq!(eff(None, None), None);
    }
}

#[cfg(test)]
mod missing_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use engine_domain::{
        Confidence, Device, Id, ItemKind, ItemQuery, ItemRepo, ItemUpsert, LibraryKind,
        LibraryRepo, NewLibrary, NewUser, Policy, UserRepo,
    };
    use engine_testkit::FakeRepos;

    use crate::{Core, CoreConfig, Repos, Session};

    fn upsert(library: Id, kind: ItemKind, title: &str) -> ItemUpsert {
        ItemUpsert {
            library,
            kind,
            parent: None,
            existing: None,
            logical_key: format!("{kind}:{title}"),
            content_key: format!("name:{kind}:{title}"),
            title: title.into(),
            original_title: None,
            sort_title: title.to_lowercase(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        }
    }

    #[test]
    fn every_user_facing_list_leaves_missing_items_out() {
        let repos = FakeRepos::new();
        let user = UserRepo::create(
            &repos,
            NewUser {
                name: "alice".into(),
                password_hash: None,
                policy: Policy::default(),
                now: 1,
            },
        )
        .unwrap();
        let lib = LibraryRepo::create(
            &repos,
            NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Movies,
                roots: vec!["/m".into()],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap();
        let ids = ItemRepo::upsert_batch(
            &repos,
            vec![
                upsert(lib.id, ItemKind::Movie, "Heat"),
                upsert(lib.id, ItemKind::Movie, "Heat Gone"),
            ],
        )
        .unwrap();
        ItemRepo::mark_missing(&repos, &[ids[1]], 5).unwrap();
        let core = Core::new(
            Repos::from_one(repos),
            CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        );
        let session = Session {
            device: Device {
                id: Id::from_bytes([9; 16]),
                user_id: user.id,
                device_id: "d".into(),
                name: "d".into(),
                app: "t".into(),
                app_version: "1".into(),
                token_hash: "h".into(),
                created_at: 1,
                last_seen_at: 1,
                last_ip: None,
                pin_login: false,
            },
            user,
        };
        let titles = |q: ItemQuery| -> Vec<String> {
            core.items(&session, q)
                .unwrap()
                .items
                .into_iter()
                .map(|v| v.row.title)
                .collect()
        };
        // Search, plain listing, and a query that asks for everything: none shows the missing one.
        let search = ItemQuery {
            search: Some("Heat".into()),
            recursive: true,
            ..ItemQuery::default()
        };
        assert_eq!(titles(search), ["Heat"]);
        let all = ItemQuery {
            recursive: true,
            ..ItemQuery::default()
        };
        assert_eq!(titles(all.clone()), ["Heat"]);
        let page = core.items(&session, all).unwrap();
        assert_eq!(page.total, Some(1));
        // A caller cannot switch the hiding off.
        let off = ItemQuery {
            hide_missing: false,
            recursive: true,
            ..ItemQuery::default()
        };
        assert_eq!(titles(off), ["Heat"]);
        // The internal list door (resume, mark played, episodes) hides them as well.
        let rows = core
            .visible_rows(
                &session,
                ItemQuery {
                    recursive: true,
                    ..ItemQuery::default()
                },
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn visible_rows_applies_the_users_library_visibility_in_the_query() {
        let repos = FakeRepos::new();
        let mk_lib = |name: &str| {
            LibraryRepo::create(
                &repos,
                NewLibrary {
                    name: name.into(),
                    kind: LibraryKind::Movies,
                    roots: vec![format!("/{name}").into()],
                    language: None,
                    country: None,
                    music_enabled: false,
                    now: 1,
                },
            )
            .unwrap()
        };
        let (open, hidden) = (mk_lib("open"), mk_lib("hidden"));
        let user = UserRepo::create(
            &repos,
            NewUser {
                name: "bob".into(),
                password_hash: None,
                policy: Policy {
                    enable_all_folders: false,
                    enabled_folders: vec![open.id],
                    ..Policy::default()
                },
                now: 1,
            },
        )
        .unwrap();
        ItemRepo::upsert_batch(
            &repos,
            vec![
                upsert(hidden.id, ItemKind::Movie, "Aaa"),
                upsert(open.id, ItemKind::Movie, "Zzz"),
            ],
        )
        .unwrap();
        let core = Core::new(
            Repos::from_one(repos),
            CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        );
        let session = Session {
            device: Device {
                id: Id::from_bytes([9; 16]),
                user_id: user.id,
                device_id: "d".into(),
                name: "d".into(),
                app: "t".into(),
                app_version: "1".into(),
                token_hash: "h".into(),
                created_at: 1,
                last_seen_at: 1,
                last_ip: None,
                pin_login: false,
            },
            user,
        };
        // One slot: the hidden title sorts first and must not use it up.
        let rows = core
            .visible_rows(
                &session,
                ItemQuery {
                    recursive: true,
                    limit: 1,
                    sort: vec![(
                        engine_domain::SortField::SortName,
                        engine_domain::SortOrder::Ascending,
                    )],
                    ..ItemQuery::default()
                },
            )
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            ["Zzz"]
        );
    }

    #[test]
    fn latest_paged_equals_latest_read_everything() {
        use engine_domain::{Numbers, ParentRef};
        let repos = FakeRepos::new();
        let mk_lib = |name: &str, kind: LibraryKind| {
            LibraryRepo::create(
                &repos,
                NewLibrary {
                    name: name.into(),
                    kind,
                    roots: vec![format!("/{name}").into()],
                    language: None,
                    country: None,
                    music_enabled: false,
                    now: 1,
                },
            )
            .unwrap()
        };
        let tv_a = mk_lib("tv-a", LibraryKind::Shows);
        let tv_b = mk_lib("tv-b", LibraryKind::Shows);
        let tv_hidden = mk_lib("tv-hidden", LibraryKind::Shows);
        let films = mk_lib("films", LibraryKind::Movies);
        let mk_user = |name: &str, policy: Policy| {
            UserRepo::create(
                &repos,
                NewUser {
                    name: name.into(),
                    password_hash: None,
                    policy,
                    now: 1,
                },
            )
            .unwrap()
        };
        let admin = mk_user("admin", Policy::default());
        let limited = mk_user(
            "limited",
            Policy {
                enable_all_folders: false,
                enabled_folders: vec![tv_a.id, films.id],
                ..Policy::default()
            },
        );
        let mut clock = 1_000i64;
        let mut at = |repos: &FakeRepos, n: i64| {
            clock += n;
            repos.set_now(clock);
        };
        // (library, series title, year, episodes per series)
        let shows: [(Id, &str, Option<i32>, u32); 9] = [
            (tv_a.id, "Same Name", Some(2001), 3),
            (tv_a.id, "Same Name", Some(2015), 2),
            (tv_b.id, "Same Name", Some(2001), 3),
            (tv_a.id, "Alpha", None, 4),
            (tv_b.id, "Beta", Some(1999), 2),
            (tv_hidden.id, "Secret", None, 3),
            (tv_a.id, "Gamma", None, 5),
            (tv_b.id, "Alpha", None, 4),
            (tv_hidden.id, "Same Name", Some(2015), 2),
        ];
        // Series and season are created with the first episode; later episodes hang on the season.
        let mut seasons: Vec<Option<Id>> = vec![None; shows.len()];
        for round in 0..5u32 {
            for (i, (lib, title, year, n)) in shows.iter().enumerate() {
                if round >= *n {
                    continue;
                }
                let tag = format!("{title}-{i}");
                let mut ep = upsert(*lib, ItemKind::Episode, &format!("{tag}-e{round}"));
                ep.numbers = Some(Numbers {
                    season: Some(1),
                    episode: Some(round + 1),
                    end_episode: None,
                    abs_episode: None,
                    air_date: None,
                    ..Numbers::default()
                });
                at(&repos, 7);
                let batch = match seasons[i] {
                    Some(season) => {
                        ep.parent = Some(ParentRef::Existing(season));
                        vec![ep]
                    }
                    None => {
                        let mut series = upsert(*lib, ItemKind::Series, &tag);
                        series.title = (*title).into();
                        series.year = *year;
                        let mut season = upsert(*lib, ItemKind::Season, &format!("{tag}-s1"));
                        season.parent = Some(ParentRef::InBatch(0));
                        ep.parent = Some(ParentRef::InBatch(1));
                        vec![series, season, ep]
                    }
                };
                let ids = ItemRepo::upsert_batch(&repos, batch).unwrap();
                if seasons[i].is_none() {
                    seasons[i] = Some(ids[1]);
                }
            }
            for m in 0..4 {
                at(&repos, 5);
                let movie = upsert(films.id, ItemKind::Movie, &format!("movie-{round}-{m}"));
                ItemRepo::upsert_batch(&repos, vec![movie]).unwrap();
            }
        }
        let core = Core::new(
            Repos::from_one(repos),
            CoreConfig {
                server_id: Id::from_bytes([7; 16]),
                server_name: "T".into(),
                quick_connect_enabled: false,
            },
        );
        let session = |user: engine_domain::User| Session {
            device: Device {
                id: Id::from_bytes([9; 16]),
                user_id: user.id,
                device_id: "d".into(),
                name: "d".into(),
                app: "t".into(),
                app_version: "1".into(),
                token_hash: "h".into(),
                created_at: 1,
                last_seen_at: 1,
                last_ip: None,
                pin_login: false,
            },
            user,
        };
        let mut checked = 0;
        for user in [admin, limited] {
            let s = session(user);
            for parent in [
                None,
                Some(tv_a.id),
                Some(tv_b.id),
                Some(tv_hidden.id),
                Some(films.id),
            ] {
                for group in [true, false] {
                    for limit in [1, 2, 3, 5, 8, 20, 100] {
                        let ids = |paged| -> Vec<Id> {
                            core.latest_impl(
                                &s,
                                &super::LatestQuery {
                                    parent,
                                    limit,
                                    group,
                                    ..super::LatestQuery::default()
                                },
                                paged,
                            )
                            .unwrap()
                            .into_iter()
                            .map(|v| v.row.id)
                            .collect()
                        };
                        let (old, new) = (ids(false), ids(true));
                        assert_eq!(old, new, "parent {parent:?} group {group} limit {limit}");
                        checked += 1;
                        if parent.is_none() && group && limit == 100 {
                            assert!(!old.is_empty());
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 2 * 5 * 2 * 7);
    }
}

/// Source files and widths for the image warm-up: item pictures by kind, person portraits at the
/// cast sizes; one entry per file (a shared file gets the widths of every use), input order kept.
fn warm_targets(items: &[ImageRow], people: &[ImageRow]) -> Vec<engine_images::WarmTarget> {
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<engine_images::WarmTarget> = Vec::new();
    let mut add = |row: &ImageRow, widths: &[u32]| {
        let i = *at.entry(row.path.clone()).or_insert_with(|| {
            out.push(engine_images::WarmTarget {
                path: std::path::PathBuf::from(&row.path),
                tag: row.tag.clone(),
                widths: Vec::new(),
            });
            out.len() - 1
        });
        for w in widths {
            if !out[i].widths.contains(w) {
                out[i].widths.push(*w);
            }
        }
    };
    for row in items {
        let kind = if row.kind == "poster" {
            "primary"
        } else {
            row.kind.as_str()
        };
        if let Some((_, widths)) = engine_images::WARM_WIDTHS.iter().find(|(k, _)| *k == kind) {
            add(row, widths);
        }
    }
    for row in people {
        if matches!(row.kind.as_str(), "primary" | "poster") {
            add(row, engine_images::WARM_PERSON_WIDTHS);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod warm_tests {
    use super::*;

    fn row(owner: ImageOwner, kind: &str, path: &str) -> ImageRow {
        ImageRow {
            id: Id::from_bytes([1; 16]),
            owner,
            owner_id: Id::from_bytes([2; 16]),
            kind: kind.into(),
            idx: 0,
            source: "local".into(),
            path: path.into(),
            width: None,
            height: None,
            blurhash: None,
            dominant_rgb: None,
            tag: "t".into(),
            fetched_at: 1,
        }
    }

    #[test]
    fn widths_follow_the_kind_and_a_shared_file_is_listed_once() {
        let items = [
            row(ImageOwner::Item, "backdrop", "/a/bd.jpg"),
            row(ImageOwner::Item, "poster", "/a/p.jpg"),
            row(ImageOwner::Item, "primary", "/a/bd.jpg"), // same file used as primary
            row(ImageOwner::Item, "thumb", "/a/t.jpg"),
            row(ImageOwner::Item, "logo", "/a/logo.png"), // not asked by the web
        ];
        let people = [row(ImageOwner::Person, "primary", "/c/x.jpg")];
        let t = warm_targets(&items, &people);
        let paths: Vec<_> = t.iter().map(|t| t.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/a/bd.jpg", "/a/p.jpg", "/a/t.jpg", "/c/x.jpg"]);
        assert_eq!(t[0].widths, [64, 480, 1280, 1920, 320]);
        assert_eq!(t[1].widths, [320]);
        assert_eq!(t[2].widths, [600]);
        assert_eq!(t[3].widths, [200, 320]);
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    fn series(name: &str, year: Option<i32>) -> Ident {
        (format!("{name}|None"), None, year)
    }

    #[test]
    fn remakes_with_the_same_title_and_different_years_are_two_series() {
        let (old, new) = (
            series("the blind notebook", Some(1982)),
            series("the blind notebook", Some(2009)),
        );
        assert!(!same_identity(&old, &new));
        assert!(same_identity(
            &old,
            &series("the blind notebook", Some(1982))
        ));
        // A folder without a year still merges with a twin that has one.
        assert!(same_identity(&old, &series("the blind notebook", None)));
        assert!(!same_identity(&old, &series("another show", Some(1982))));
    }

    /// Every order of four out of twelve identities that share names, ids and years.
    #[test]
    fn the_lookup_keeps_what_a_comparison_with_each_title_before_keeps() {
        let mut all: Vec<Ident> = Vec::new();
        for name in ["a", "b"] {
            for (tmdb, year) in [
                (None, None),
                (None, Some(1982)),
                (None, Some(2009)),
                (Some("1"), None),
                (Some("1"), Some(1982)),
                (Some("2"), Some(1982)),
            ] {
                all.push((name.to_owned(), tmdb.map(str::to_owned), year));
            }
        }
        let n = all.len();
        for pick in 0..n.pow(4) {
            let mut seen = SeenIdents::default();
            let mut kept: Vec<&Ident> = Vec::new();
            for place in 0..4 {
                let next = &all[pick / n.pow(place) % n];
                let first = !kept.iter().any(|k| same_identity(k, next));
                if first {
                    kept.push(next);
                }
                assert_eq!(seen.first(next.clone()), first, "{next:?} after {kept:?}");
            }
        }
    }
}

#[cfg(test)]
mod genre_inherit_tests {
    use super::*;

    fn id(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    fn tags(album: &[&str], artist: &[&str]) -> impl FnMut(Id) -> Result<Vec<String>> {
        let (album, artist) = (
            album.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            artist.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        );
        move |o| {
            Ok(if o == id(1) {
                album.clone()
            } else {
                artist.clone()
            })
        }
    }

    #[test]
    fn a_track_without_genres_takes_its_albums_then_its_artists() {
        let owners = [id(1), id(2)];
        let none = Vec::new;
        let eg = |own, t| effective_genres(own, &owners, t).unwrap();
        assert_eq!(eg(none(), tags(&["Pop"], &["Soul"])), ["Pop"]);
        assert_eq!(eg(none(), tags(&[], &["Soul"])), ["Soul"]);
        assert!(eg(none(), tags(&[], &[])).is_empty());
        // Its own genre wins over the album's.
        assert_eq!(eg(vec!["Rock".into()], tags(&["Pop"], &[])), ["Rock"]);
    }
}

#[cfg(test)]
mod language_tests {
    #![allow(clippy::unwrap_used)]

    use engine_domain::{Id, SettingRepo};
    use engine_testkit::FakeRepos;

    use crate::{Core, CoreConfig, Repos};

    /// Titles and texts were German, found from the time zone, the genres English.
    #[test]
    fn genres_are_named_in_the_language_the_server_found_until_one_is_chosen() {
        let repos = FakeRepos::new();
        let core = |found: Option<&str>| {
            Core::new(
                Repos::from_one(repos.clone()),
                CoreConfig {
                    server_id: Id::from_bytes([9; 16]),
                    server_name: "t".into(),
                    quick_connect_enabled: true,
                },
            )
            .with_default_language(found.map(str::to_owned))
        };
        let of = |c: &Core| (c.genre_language(), c.metadata_locale());
        let pair = |l: &str, c: &str| (l.to_owned(), c.to_owned());
        assert_eq!(of(&core(Some("de-DE"))), ("de-DE".into(), pair("de", "DE")));
        assert_eq!(of(&core(None)), ("en".into(), pair("en", "US")));
        SettingRepo::set(&repos, "metadata.language", "fr".into(), 1).unwrap();
        assert_eq!(of(&core(Some("de-DE"))), ("fr".into(), pair("fr", "FR")));
    }
}
